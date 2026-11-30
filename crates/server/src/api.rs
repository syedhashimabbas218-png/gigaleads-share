//! JSON/binary endpoints used by the recorder, plus media and thumbnail serving.

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Extension, Json, Router,
};
use reel_app::state::AppState;
use reel_core::{
    ids,
    jobs::kind,
    models::{self, status},
    now_secs,
    signing::media_path,
    storage::{ext_for_mime, StorageError},
    CurrentUser,
};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

pub fn routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/api/app/videos", post(create_video))
        .route(
            "/api/app/videos/{id}/chunks/{seq}",
            put(upload_chunk).layer(DefaultBodyLimit::max(state.ctx.config.max_chunk_bytes)),
        )
        .route("/api/app/videos/{id}/complete", post(complete_video))
        .route("/api/app/videos/{id}", delete(discard_video))
        .route("/m/{id}/{file}", get(media))
        .route("/s/{token}/thumb.jpg", get(public_thumbnail))
}

type ApiResult<T> = Result<T, ApiError>;

pub struct ApiError(StatusCode, serde_json::Value);

impl ApiError {
    fn msg(code: StatusCode, msg: &str) -> Self {
        Self(code, serde_json::json!({ "error": msg }))
    }
    fn not_found() -> Self {
        Self::msg(StatusCode::NOT_FOUND, "video not found")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

impl From<sqlx_error::Error> for ApiError {
    fn from(e: sqlx_error::Error) -> Self {
        tracing::error!("database error: {e}");
        Self::msg(StatusCode::INTERNAL_SERVER_ERROR, "database error")
    }
}

mod sqlx_error {
    pub type Error = reel_core::models::DbError;
}

impl From<StorageError> for ApiError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::InvalidId | StorageError::InvalidFile => Self::msg(StatusCode::BAD_REQUEST, &e.to_string()),
            StorageError::MissingChunks(missing) => {
                Self(StatusCode::CONFLICT, serde_json::json!({ "error": "missing chunks", "missing": missing }))
            }
            StorageError::Io(e) => {
                tracing::error!("storage error: {e}");
                Self::msg(StatusCode::INTERNAL_SERVER_ERROR, "storage error")
            }
        }
    }
}

/// Loads a video the current user owns.
async fn owned_video(state: &AppState, user: &CurrentUser, id: &str) -> ApiResult<models::Video> {
    if !ids::is_valid_id(id) {
        return Err(ApiError::not_found());
    }
    match models::get_video(&state.ctx.db, id).await? {
        Some(v) if v.is_owned_by(&user.id) => Ok(v),
        _ => Err(ApiError::not_found()),
    }
}

#[derive(Deserialize)]
pub struct CreateVideo {
    #[serde(default)]
    title: String,
    mime: Option<String>,
}

/// Called when recording starts; the link exists before the first frame is uploaded.
async fn create_video(
    State(state): State<AppState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<CreateVideo>,
) -> ApiResult<impl IntoResponse> {
    let mime = body.mime.filter(|m| m.starts_with("video/") && m.len() < 100);
    let v = models::create_video(&state.ctx.db, &user.id, &body.title, mime.as_deref()).await?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({
            "id": v.id,
            "team_url": state.ctx.team_url(&v.id),
        })),
    ))
}

async fn upload_chunk(
    State(state): State<AppState>,
    Extension(user): Extension<CurrentUser>,
    Path((id, seq)): Path<(String, i64)>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let v = owned_video(&state, &user, &id).await?;
    if v.status != status::RECORDING {
        return Err(ApiError::msg(StatusCode::CONFLICT, "recording already finished"));
    }
    if body.is_empty() {
        return Err(ApiError::msg(StatusCode::BAD_REQUEST, "empty chunk"));
    }
    state.ctx.storage.write_chunk(&id, seq, &body).await?;
    models::note_chunk(&state.ctx.db, &id, seq).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Complete {
    chunk_count: i64,
    duration_ms: Option<i64>,
    mime: Option<String>,
}

/// "Stop" was pressed and every chunk is uploaded: start processing.
async fn complete_video(
    State(state): State<AppState>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<String>,
    Json(body): Json<Complete>,
) -> ApiResult<Json<serde_json::Value>> {
    let v = owned_video(&state, &user, &id).await?;
    let done = serde_json::json!({ "id": v.id, "team_url": state.ctx.team_url(&v.id) });
    if v.status != status::RECORDING {
        return Ok(Json(done)); // already completed (e.g. a retried request)
    }
    if body.chunk_count < 1 || body.chunk_count > reel_core::storage::MAX_CHUNKS {
        return Err(ApiError::msg(StatusCode::BAD_REQUEST, "nothing was recorded"));
    }
    let missing = state.ctx.storage.missing_chunks(&id, body.chunk_count).await?;
    if !missing.is_empty() {
        return Err(StorageError::MissingChunks(missing).into());
    }
    let mime = body.mime.filter(|m| m.starts_with("video/") && m.len() < 100);
    // The file extension used when joining chunks must match what was recorded.
    if let (Some(created), Some(sent)) = (v.source_mime.as_deref(), mime.as_deref()) {
        if ext_for_mime(created) != ext_for_mime(sent) {
            tracing::warn!(video = %id, created, sent, "recorder changed container; using {sent}");
        }
    }
    models::mark_processing(&state.ctx.db, &id, body.chunk_count, mime.as_deref(), body.duration_ms.filter(|d| *d > 0))
        .await?;
    state.ctx.jobs.enqueue(&state.ctx.db, &id, kind::FINALIZE).await?;
    Ok(Json(done))
}

/// "Discard" while recording.
async fn discard_video(
    State(state): State<AppState>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    owned_video(&state, &user, &id).await?;
    models::delete_video(&state.ctx.db, &id).await?;
    state.ctx.storage.delete_video(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Signed {
    exp: i64,
    sig: String,
    /// `dl=1`: send as a download instead of playing inline.
    #[serde(default)]
    dl: Option<u8>,
}

/// Media host: serves a video file only with a valid, unexpired signature.
/// Supports Range requests (seeking) via ServeFile.
async fn media(
    State(state): State<AppState>,
    Path((id, file)): Path<(String, String)>,
    Query(q): Query<Signed>,
    req: Request,
) -> Response {
    // The player uses crossorigin="anonymous" (needed for captions), so allow our own two sites.
    let cors_origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|o| o.to_str().ok())
        .filter(|o| *o == state.ctx.config.app_origin || *o == state.ctx.config.watch_origin)
        .and_then(|o| HeaderValue::from_str(o).ok());
    if !state.ctx.signer.verify(&media_path(&id, &file), q.exp, &q.sig, now_secs()) {
        return (StatusCode::FORBIDDEN, "Link expired or invalid. Reload the page to get a fresh one.").into_response();
    }
    let Ok(path) = state.ctx.storage.file_path(&id, &file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut res = serve_file(path, req, "private, max-age=3600").await;
    // Always vary on Origin: the same URL is fetched both with CORS (player) and without (<img>),
    // and a cached non-CORS copy must not be reused for a CORS request.
    res.headers_mut().insert(header::VARY, HeaderValue::from_static("Origin"));
    if let Some(origin) = cors_origin {
        res.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    if q.dl == Some(1) && res.status().is_success() {
        let ext = file.rsplit('.').next().unwrap_or("mp4");
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"reel-{id}.{ext}\"")) {
            res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
        }
    }
    res
}

/// Watch host: stable thumbnail URL for link previews (Slack, email, WhatsApp...).
async fn public_thumbnail(State(state): State<AppState>, Path(token): Path<String>, req: Request) -> Response {
    if !ids::is_valid_share_token(&token) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let video = match models::get_video_by_share_token(&state.ctx.db, &token).await {
        Ok(Some(v)) if v.visibility() == models::Visibility::Public => v,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Some(Ok(path)) = video.thumbnail_file.as_deref().map(|f| state.ctx.storage.file_path(&video.id, f)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    serve_file(path, req, "public, max-age=300").await
}

async fn serve_file(path: std::path::PathBuf, req: Request, cache: &'static str) -> Response {
    match ServeFile::new(path).oneshot(req).await {
        Ok(res) => {
            let mut res = res.into_response();
            if res.status().is_success() || res.status() == StatusCode::PARTIAL_CONTENT {
                res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            }
            res
        }
        Err(e) => {
            tracing::error!("serving file failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Liveness + disk usage, for uptime checks and the "add storage" alert.
pub async fn health(State(state): State<AppState>) -> Json<serde_json::Value> {
    let db_ok = sqlx_ping(&state).await;
    let disk = reel_core::jobs::disk_usage(state.ctx.storage.root());
    Json(serde_json::json!({
        "ok": db_ok,
        "disk": disk.map(|d| serde_json::json!({
            "total_gb": d.total_bytes as f64 / 1e9,
            "free_gb": d.free_bytes as f64 / 1e9,
            "used_percent": (d.used_fraction() * 1000.0).round() / 10.0,
        })),
    }))
}

async fn sqlx_ping(state: &AppState) -> bool {
    models::get_video(&state.ctx.db, "000000000000").await.is_ok()
}
