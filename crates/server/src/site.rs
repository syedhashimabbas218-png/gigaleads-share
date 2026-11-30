//! Routes each request by hostname, and enforces what each host may serve:
//!
//! | Host    | Serves                                       | Login                 |
//! |---------|----------------------------------------------|-----------------------|
//! | app.    | everything except /m/ and /s/                | required (Access JWT) |
//! | watch.  | /s/*, /api/public/*, /pkg/*, /assets/*       | none                  |
//! | media.  | /m/* (signed, expiring URLs)                 | signature             |
//!
//! Even if Cloudflare were misconfigured, the watch and media hosts can't reach the library,
//! and the app host can't be used without a valid login token.

use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    Json,
};
use reel_app::state::AppState;
use reel_core::{auth::ACCESS_JWT_HEADER, models, Config, CurrentUser};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    App,
    Watch,
    Media,
}

pub fn classify(config: &Config, host: &str) -> Option<Site> {
    let host = host.to_lowercase();
    if host == Config::host_of(&config.app_origin) {
        Some(Site::App)
    } else if host == Config::host_of(&config.watch_origin) {
        Some(Site::Watch)
    } else if host == Config::host_of(&config.media_origin) {
        Some(Site::Media)
    } else {
        None
    }
}

fn is_static(path: &str) -> bool {
    path.starts_with("/pkg/") || path.starts_with("/assets/") || path == "/favicon.ico"
}

fn watch_allows(path: &str) -> bool {
    path.starts_with("/s/") || path.starts_with("/api/public/") || is_static(path) || path == "/robots.txt"
}

fn app_allows(path: &str) -> bool {
    !(path.starts_with("/m/") || path.starts_with("/s/") || path.starts_with("/api/public/"))
}

fn request_host(req: &Request) -> Option<String> {
    req.headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.to_string()))
}

pub async fn guard(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let config = &state.ctx.config;
    let path = req.uri().path().to_string();
    let host = request_host(&req).unwrap_or_default();

    if path == "/healthz" {
        return next.run(req).await;
    }

    let Some(site) = classify(config, &host) else {
        // Dev convenience: http://localhost:3000/... -> the app host.
        let bare = host.split(':').next().unwrap_or_default();
        if state.ctx.auth.is_dev() && (bare == "localhost" || bare == "127.0.0.1") {
            let pq = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
            return Redirect::temporary(&format!("{}{pq}", config.app_origin)).into_response();
        }
        return (StatusCode::MISDIRECTED_REQUEST, "Unknown host").into_response();
    };

    let allowed = match site {
        Site::App => app_allows(&path),
        Site::Watch => watch_allows(&path),
        Site::Media => path.starts_with("/m/"),
    };
    if !allowed {
        // A share link opened on the app host: send it to the public host.
        if site == Site::App && path.starts_with("/s/") {
            return Redirect::temporary(&format!("{}{path}", config.watch_origin)).into_response();
        }
        return not_found();
    }

    if site == Site::App && !is_static(&path) {
        let token = req.headers().get(ACCESS_JWT_HEADER).and_then(|v| v.to_str().ok());
        let identity = match state.ctx.auth.identify(token).await {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(%path, "rejected request: {e}");
                return unauthorized(&path, &e.to_string());
            }
        };
        let user = match models::upsert_user(&state.ctx.db, &identity.email, None).await {
            Ok(u) => u,
            Err(e) => {
                tracing::error!("user lookup failed: {e}");
                return (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response();
            }
        };
        req.extensions_mut().insert(CurrentUser { id: user.id, email: user.email, name: user.name });
    }

    req.extensions_mut().insert(site);
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("strict-origin-when-cross-origin"));
    if site != Site::Media {
        h.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    }
    if site == Site::Watch {
        h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    }
    res
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

fn unauthorized(path: &str, reason: &str) -> Response {
    if path.starts_with("/api/") {
        (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": reason }))).into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "Please sign in through your company login to use Gigaleads Share.").into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_rules() {
        assert!(watch_allows("/s/abc"));
        assert!(watch_allows("/api/public/public_video"));
        assert!(watch_allows("/pkg/reel.wasm"));
        assert!(!watch_allows("/"));
        assert!(!watch_allows("/v/abc"));
        assert!(!watch_allows("/api/app/list_videos"));
        assert!(!watch_allows("/m/abc/video.mp4"));
        assert!(app_allows("/"));
        assert!(app_allows("/api/app/list_videos"));
        assert!(!app_allows("/m/abc/video.mp4"));
        assert!(!app_allows("/api/public/public_video"));
    }
}
