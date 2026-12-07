//! Data shared by server and browser, and the server functions the pages call.
//!
//! Server functions live under two prefixes so the host router can allow exactly the
//! right ones per hostname:
//! - `/api/app/*`    team app only (requires login)
//! - `/api/public/*` the public share page

use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserInfo {
    pub email: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Library {
    pub now_ms: i64,
    pub videos: Vec<VideoCard>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoCard {
    pub id: String,
    pub comment_count: i64,
    /// Unique viewers other than the owner.
    pub view_count: i64,
    /// The link to copy from the card: public if the video is public, team link otherwise.
    pub link: String,
    pub title: String,
    pub owner_name: String,
    pub is_mine: bool,
    pub status: String,
    pub visibility: String,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub thumbnail_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoDetail {
    pub now_ms: i64,
    pub comment_count: i64,
    pub view_count: i64,
    /// Owner allows comments from people with the public link.
    pub public_comments: bool,
    pub id: String,
    pub title: String,
    pub owner_name: String,
    pub is_mine: bool,
    pub status: String,
    pub visibility: String,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub playback_url: Option<String>,
    pub playback_mime: Option<String>,
    pub thumbnail_url: Option<String>,
    pub download_url: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub size_bytes: Option<i64>,
    pub team_url: String,
    /// WebVTT captions from the transcript, once it exists.
    pub captions_url: Option<String>,
    pub captions_lang: Option<String>,
    /// Only when visibility is "public".
    pub public_url: Option<String>,
    pub error: Option<String>,
}

/// AI overview for the side panel. `status`: none | pending | transcribing | summarizing |
/// ready | failed | unavailable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiOverview {
    pub status: String,
    pub message: Option<String>,
    pub summary: Option<String>,
    pub chapters: Vec<AiChapter>,
    pub action_items: Vec<String>,
    pub suggested_title: Option<String>,
    pub transcript: Vec<TranscriptLine>,
}

impl AiOverview {
    pub fn in_progress(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "transcribing" | "summarizing")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiChapter {
    pub start_ms: i64,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommentView {
    pub id: String,
    pub author_name: String,
    pub is_guest: bool,
    pub is_mine: bool,
    pub can_delete: bool,
    pub body: String,
    pub timestamp_ms: Option<i64>,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommentThread {
    pub now_ms: i64,
    pub comments: Vec<CommentView>,
    pub can_comment: bool,
}

/// Emoji people can react with, in the order the bar shows them.
pub const REACTIONS: [&str; 8] = ["👍", "👏", "❤️", "😂", "🎉", "😮", "🔥", "👀"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReactionView {
    pub id: String,
    pub emoji: String,
    pub author_name: String,
    pub is_mine: bool,
    /// Moment in the video, if they reacted while it played.
    pub timestamp_ms: Option<i64>,
}

/// Who watched a video (for its owner).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewers {
    pub now_ms: i64,
    /// Unique viewers, team and outside.
    pub total: i64,
    pub team: Vec<TeamViewer>,
    /// People who watched through the public link without being signed in.
    pub outside: i64,
    /// Team members who haven't watched yet (empty for private videos).
    pub not_yet: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamViewer {
    pub name: String,
    pub email: String,
    /// Share of the video seen in their best sitting, 0-100.
    pub percent: i64,
    pub completed: bool,
    pub last_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub video_id: String,
    pub start_ms: i64,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedVideo {
    pub now_ms: i64,
    pub comment_count: i64,
    pub public_comments: bool,
    pub title: String,
    pub owner_name: String,
    pub status: String,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub playback_url: Option<String>,
    pub playback_mime: Option<String>,
    /// Signed media URL, for the player poster.
    pub poster_url: Option<String>,
    /// Stable URL on the watch host, for link previews.
    pub preview_image_url: Option<String>,
    pub captions_url: Option<String>,
    pub captions_lang: Option<String>,
    pub page_url: String,
}

#[cfg(feature = "ssr")]
pub mod server {
    use leptos::prelude::*;
    use reel_core::{models::Video, CurrentUser, Ctx};

    use super::*;
    use crate::state::AppState;

    pub fn ctx() -> Result<Ctx, ServerFnError> {
        use_context::<AppState>().map(|s| s.ctx).ok_or_else(|| ServerFnError::new("server state missing"))
    }

    /// The logged-in user, set by the host guard middleware on the app host.
    pub async fn current_user() -> Result<CurrentUser, ServerFnError> {
        let axum::Extension(user) = leptos_axum::extract::<axum::Extension<CurrentUser>>()
            .await
            .map_err(|_| ServerFnError::new("not signed in"))?;
        Ok(user)
    }

    /// The team member on a public page, if they're signed in (Google sign-in only). For
    /// attribution only: it grants no access.
    pub async fn signed_in_viewer() -> Option<CurrentUser> {
        leptos_axum::extract::<axum::Extension<reel_core::auth::SignedInViewer>>().await.ok().map(|e| e.0 .0)
    }

    pub fn reaction_view(r: reel_core::models::Reaction, by: Option<reel_core::models::Reactor<'_>>) -> ReactionView {
        ReactionView {
            is_mine: by.is_some_and(|b| b.made(&r)),
            id: r.id,
            emoji: r.emoji,
            author_name: r.author_name,
            timestamp_ms: r.timestamp_ms,
        }
    }

    /// How much of the video one sitting covered, from what the player reports.
    pub fn watched(v: &Video, watched_ms: i64) -> i64 {
        watched_ms.clamp(0, v.duration_ms.filter(|d| *d > 0).unwrap_or(24 * 3600 * 1000))
    }

    /// Counts as a view after a few seconds of watching (half of a very short video).
    pub fn counts_as_view(v: &Video, watched_ms: i64) -> bool {
        watched_ms >= reel_core::models::VIEW_AFTER_MS.min(v.duration_ms.unwrap_or(i64::MAX) / 2).max(1000)
    }

    /// "Watched it all": they reached the end having seen most of it (not just skipped there).
    pub fn finished(v: &Video, watched_ms: i64, reached_end: bool) -> bool {
        reached_end && v.duration_ms.is_none_or(|d| watched_ms + 1500 >= d * 9 / 10)
    }

    pub fn not_found() -> ServerFnError {
        if let Some(res) = use_context::<leptos_axum::ResponseOptions>() {
            res.set_status(axum::http::StatusCode::NOT_FOUND);
        }
        ServerFnError::new("Video not found")
    }

    pub async fn load_visible(ctx: &Ctx, user: &CurrentUser, id: &str) -> Result<Video, ServerFnError> {
        if !reel_core::ids::is_valid_id(id) {
            return Err(not_found());
        }
        match reel_core::models::get_video(&ctx.db, id).await.map_err(db_err)? {
            Some(v) if v.can_view(&user.id) => Ok(v),
            _ => Err(not_found()),
        }
    }

    pub async fn load_editable(ctx: &Ctx, user: &CurrentUser, id: &str) -> Result<Video, ServerFnError> {
        let v = load_visible(ctx, user, id).await?;
        if !v.can_edit(&user.id) {
            return Err(ServerFnError::new("Only the owner can change this video"));
        }
        Ok(v)
    }

    pub fn db_err(e: reel_core::models::DbError) -> ServerFnError {
        leptos::logging::error!("database error: {e}");
        ServerFnError::new("database error")
    }

    pub fn card(ctx: &Ctx, user: &CurrentUser, v: Video) -> VideoCard {
        let public = v.visibility() == reel_core::models::Visibility::Public;
        VideoCard {
            comment_count: v.comment_count,
            view_count: v.view_count,
            link: if public { ctx.public_url(&v.share_token) } else { ctx.team_url(&v.id) },
            thumbnail_url: v.thumbnail_file.as_deref().map(|f| ctx.media_url(&v.id, f)),
            is_mine: v.owner_id == user.id,
            id: v.id,
            title: v.title,
            owner_name: v.owner_name,
            status: v.status,
            visibility: v.visibility,
            duration_ms: v.duration_ms,
            created_at: v.created_at,
        }
    }

    pub fn overview(row: Option<reel_core::ai::AiRow>) -> AiOverview {
        let Some(row) = row else {
            return AiOverview {
                status: "none".into(),
                message: None,
                summary: None,
                chapters: vec![],
                action_items: vec![],
                suggested_title: None,
                transcript: vec![],
            };
        };
        AiOverview {
            chapters: row.chapters().into_iter().map(|c| AiChapter { start_ms: c.start_ms, title: c.title }).collect(),
            action_items: row.action_items(),
            transcript: row
                .transcript()
                .into_iter()
                .map(|s| TranscriptLine { start_ms: s.start_ms, end_ms: s.end_ms, text: s.text })
                .collect(),
            status: row.status,
            message: row.message,
            summary: row.summary,
            suggested_title: row.suggested_title,
        }
    }

    /// Captions URL + language, if a transcript exists.
    pub async fn captions(ctx: &Ctx, video_id: &str) -> (Option<String>, Option<String>) {
        match reel_core::ai::get(&ctx.db, video_id).await {
            Ok(Some(row)) if row.transcript_json.is_some() => (Some(ctx.media_url(video_id, "captions.vtt")), row.language),
            _ => (None, None),
        }
    }

    pub fn comment_view(c: reel_core::models::Comment, viewer: Option<&str>, video_owner: &str) -> CommentView {
        let is_mine = viewer.is_some() && c.user_id.as_deref() == viewer;
        CommentView {
            is_guest: c.user_id.is_none(),
            can_delete: is_mine || viewer == Some(video_owner),
            is_mine,
            id: c.id,
            author_name: c.author_name,
            body: c.body,
            timestamp_ms: c.timestamp_ms,
            created_at: c.created_at,
        }
    }

    pub async fn public_video_by_token(ctx: &Ctx, token: &str) -> Result<Video, ServerFnError> {
        if !reel_core::ids::is_valid_share_token(token) {
            return Err(ServerFnError::new("not found"));
        }
        match reel_core::models::get_video_by_share_token(&ctx.db, token).await.map_err(db_err)? {
            Some(v) if v.visibility() == reel_core::models::Visibility::Public => Ok(v),
            _ => Err(ServerFnError::new("not found")),
        }
    }

    pub fn detail(ctx: &Ctx, user: &CurrentUser, v: Video) -> VideoDetail {
        let public = v.visibility() == reel_core::models::Visibility::Public;
        VideoDetail {
            comment_count: v.comment_count,
            view_count: v.view_count,
            public_comments: v.public_comments,
            captions_url: None,
            captions_lang: None,
            now_ms: reel_core::now_millis(),
            playback_url: v.playback_file.as_deref().map(|f| ctx.media_url(&v.id, f)),
            download_url: v.playback_file.as_deref().map(|f| format!("{}&dl=1", ctx.media_url(&v.id, f))),
            width: v.width,
            height: v.height,
            size_bytes: v.size_bytes,
            thumbnail_url: v.thumbnail_file.as_deref().map(|f| ctx.media_url(&v.id, f)),
            team_url: ctx.team_url(&v.id),
            public_url: public.then(|| ctx.public_url(&v.share_token)),
            is_mine: v.owner_id == user.id,
            id: v.id,
            title: v.title,
            owner_name: v.owner_name,
            status: v.status,
            visibility: v.visibility,
            duration_ms: v.duration_ms,
            created_at: v.created_at,
            playback_mime: v.playback_mime,
            error: v.error,
        }
    }
}

#[server(prefix = "/api/app", endpoint = "me")]
pub async fn me() -> Result<UserInfo, ServerFnError> {
    let u = server::current_user().await?;
    Ok(UserInfo { email: u.email, name: u.name })
}

#[server(prefix = "/api/app", endpoint = "list_videos")]
pub async fn list_videos() -> Result<Library, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let videos = reel_core::models::list_videos_for(&ctx.db, &user.id, 500).await.map_err(server::db_err)?;
    Ok(Library {
        now_ms: reel_core::now_millis(),
        videos: videos
            .into_iter()
            // Recordings still in progress (or abandoned) are noise in the library.
            .filter(|v| v.status != reel_core::models::status::RECORDING)
            .map(|v| server::card(&ctx, &user, v))
            .collect(),
    })
}

#[server(prefix = "/api/app", endpoint = "get_video")]
pub async fn get_video(id: String) -> Result<VideoDetail, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    let (captions_url, captions_lang) = server::captions(&ctx, &v.id).await;
    Ok(VideoDetail { captions_url, captions_lang, ..server::detail(&ctx, &user, v) })
}

#[server(prefix = "/api/app", endpoint = "get_overview")]
pub async fn get_overview(id: String) -> Result<AiOverview, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    Ok(server::overview(reel_core::ai::get(&ctx.db, &v.id).await.map_err(server::db_err)?))
}

/// Re-runs transcription and summary (owner only).
#[server(prefix = "/api/app", endpoint = "regenerate_overview")]
pub async fn regenerate_overview(id: String) -> Result<(), ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_editable(&ctx, &user, &id).await?;
    if v.playback_file.is_none() {
        return Err(ServerFnError::new("The video is still being processed"));
    }
    reel_core::ai::reset(&ctx.db, &v.id).await.map_err(server::db_err)?;
    ctx.jobs.enqueue(&ctx.db, &v.id, reel_core::jobs::kind::TRANSCRIBE).await.map_err(server::db_err)?;
    Ok(())
}

#[server(prefix = "/api/app", endpoint = "rename_video")]
pub async fn rename_video(id: String, title: String) -> Result<String, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    server::load_editable(&ctx, &user, &id).await?;
    reel_core::models::rename_video(&ctx.db, &id, &title).await.map_err(server::db_err)?;
    Ok(reel_core::models::clean_title(&title))
}

#[server(prefix = "/api/app", endpoint = "set_visibility")]
pub async fn set_visibility(id: String, visibility: String) -> Result<VideoDetail, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let vis = reel_core::models::Visibility::parse(&visibility).ok_or_else(|| ServerFnError::new("unknown visibility"))?;
    server::load_editable(&ctx, &user, &id).await?;
    reel_core::models::set_visibility(&ctx.db, &id, vis).await.map_err(server::db_err)?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    Ok(server::detail(&ctx, &user, v))
}

/// New public link; the old one stops working.
#[server(prefix = "/api/app", endpoint = "rotate_link")]
pub async fn rotate_link(id: String) -> Result<VideoDetail, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    server::load_editable(&ctx, &user, &id).await?;
    reel_core::models::rotate_share_token(&ctx.db, &id).await.map_err(server::db_err)?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    Ok(server::detail(&ctx, &user, v))
}

#[server(prefix = "/api/app", endpoint = "delete_video")]
pub async fn delete_video(id: String) -> Result<(), ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    server::load_editable(&ctx, &user, &id).await?;
    reel_core::models::delete_video(&ctx.db, &id).await.map_err(server::db_err)?;
    if let Err(e) = ctx.storage.delete_video(&id).await {
        leptos::logging::error!("could not delete files of {id}: {e}");
    }
    Ok(())
}

/// Public share page data. `None` for unknown tokens and videos that aren't public.
#[server(prefix = "/api/public", endpoint = "public_video")]
pub async fn public_video(token: String) -> Result<Option<SharedVideo>, ServerFnError> {
    use reel_core::models::Visibility;
    let ctx = server::ctx()?;
    if !reel_core::ids::is_valid_share_token(&token) {
        server::not_found();
        return Ok(None);
    }
    let v = match reel_core::models::get_video_by_share_token(&ctx.db, &token).await.map_err(server::db_err)? {
        Some(v) if v.visibility() == Visibility::Public => v,
        _ => {
            server::not_found();
            return Ok(None);
        }
    };
    let (captions_url, captions_lang) = server::captions(&ctx, &v.id).await;
    Ok(Some(SharedVideo {
        now_ms: reel_core::now_millis(),
        comment_count: if v.public_comments { v.comment_count } else { 0 },
        public_comments: v.public_comments,
        captions_url,
        captions_lang,
        playback_url: v.playback_file.as_deref().map(|f| ctx.media_url(&v.id, f)),
        poster_url: v.thumbnail_file.as_deref().map(|f| ctx.media_url(&v.id, f)),
        preview_image_url: v.thumbnail_file.as_ref().map(|_| format!("{}/thumb.jpg", ctx.public_url(&token))),
        page_url: ctx.public_url(&token),
        title: v.title,
        owner_name: v.owner_name,
        status: v.status,
        duration_ms: v.duration_ms,
        created_at: v.created_at,
        playback_mime: v.playback_mime,
    }))
}

#[server(prefix = "/api/public", endpoint = "public_overview")]
pub async fn public_overview(token: String) -> Result<AiOverview, ServerFnError> {
    let ctx = server::ctx()?;
    match server::public_video_by_token(&ctx, &token).await.ok() {
        Some(v) => {
            let mut o = server::overview(reel_core::ai::get(&ctx.db, &v.id).await.map_err(server::db_err)?);
            // Setup hints are for the team, not outside viewers.
            if o.status == "unavailable" || o.status == "failed" {
                o.message = None;
            }
            o.suggested_title = None;
            Ok(o)
        }
        _ => Err(ServerFnError::new("not found")),
    }
}

// ---------------------------------------------------------------- comments

#[server(prefix = "/api/app", endpoint = "list_comments")]
pub async fn list_comments(id: String) -> Result<CommentThread, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    let comments = reel_core::models::list_comments(&ctx.db, &v.id).await.map_err(server::db_err)?;
    Ok(CommentThread {
        now_ms: reel_core::now_millis(),
        comments: comments.into_iter().map(|c| server::comment_view(c, Some(&user.id), &v.owner_id)).collect(),
        can_comment: true,
    })
}

#[server(prefix = "/api/app", endpoint = "add_comment")]
pub async fn add_comment(id: String, body: String, timestamp_ms: Option<i64>) -> Result<CommentView, ServerFnError> {
    use reel_core::models::{self, Author};
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    let body = models::clean_comment(&body).ok_or_else(|| ServerFnError::new("Write something first"))?;
    let c = models::add_comment(&ctx.db, &v.id, Author::User(&user.id), &body, timestamp_ms).await.map_err(server::db_err)?;
    Ok(server::comment_view(c, Some(&user.id), &v.owner_id))
}

/// Authors can delete their own comments; video owners can delete any comment on their video.
#[server(prefix = "/api/app", endpoint = "delete_comment")]
pub async fn delete_comment(comment_id: String) -> Result<(), ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let c = reel_core::models::get_comment(&ctx.db, &comment_id)
        .await
        .map_err(server::db_err)?
        .ok_or_else(|| ServerFnError::new("Comment not found"))?;
    let v = server::load_visible(&ctx, &user, &c.video_id).await?;
    if c.user_id.as_deref() != Some(user.id.as_str()) && v.owner_id != user.id {
        return Err(ServerFnError::new("You can only delete your own comments"));
    }
    reel_core::models::delete_comment(&ctx.db, &comment_id).await.map_err(server::db_err)
}

#[server(prefix = "/api/app", endpoint = "set_public_comments")]
pub async fn set_public_comments(id: String, on: bool) -> Result<bool, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_editable(&ctx, &user, &id).await?;
    reel_core::models::set_public_comments(&ctx.db, &v.id, on).await.map_err(server::db_err)?;
    Ok(on)
}

/// Comments on the public page: only when the owner turned them on.
#[server(prefix = "/api/public", endpoint = "public_comments")]
pub async fn public_comments(token: String) -> Result<CommentThread, ServerFnError> {
    let ctx = server::ctx()?;
    let v = server::public_video_by_token(&ctx, &token).await?;
    let comments = if v.public_comments {
        reel_core::models::list_comments(&ctx.db, &v.id).await.map_err(server::db_err)?
    } else {
        vec![]
    };
    Ok(CommentThread {
        now_ms: reel_core::now_millis(),
        comments: comments.into_iter().map(|c| server::comment_view(c, None, &v.owner_id)).collect(),
        can_comment: v.public_comments,
    })
}

#[server(prefix = "/api/public", endpoint = "add_public_comment")]
pub async fn add_public_comment(token: String, name: String, body: String, timestamp_ms: Option<i64>) -> Result<CommentView, ServerFnError> {
    use reel_core::models::{self, Author};
    let ctx = server::ctx()?;
    let v = server::public_video_by_token(&ctx, &token).await?;
    if !v.public_comments {
        return Err(ServerFnError::new("Comments are turned off for this video"));
    }
    let name = models::clean_guest_name(&name).ok_or_else(|| ServerFnError::new("Add your name so the team knows who you are"))?;
    let body = models::clean_comment(&body).ok_or_else(|| ServerFnError::new("Write something first"))?;
    // Flood protection: at most 30 guest comments per video per 10 minutes.
    let recent = models::recent_guest_comments(&ctx.db, &v.id, reel_core::now_millis() - 10 * 60 * 1000)
        .await
        .map_err(server::db_err)?;
    if recent >= 30 {
        return Err(ServerFnError::new("Too many comments right now. Try again in a few minutes."));
    }
    let c = models::add_comment(&ctx.db, &v.id, Author::Guest(&name), &body, timestamp_ms).await.map_err(server::db_err)?;
    Ok(server::comment_view(c, None, &v.owner_id))
}

// ---------------------------------------------------------------- views

/// Called by the player while a team member watches (every few seconds, and when they pause or
/// leave). The owner's own plays aren't counted.
#[server(prefix = "/api/app", endpoint = "record_view")]
pub async fn record_view(id: String, watched_ms: i64, completed: bool) -> Result<(), ServerFnError> {
    use reel_core::models::{self, Viewer};
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    let watched_ms = server::watched(&v, watched_ms);
    if v.is_owned_by(&user.id) || !server::counts_as_view(&v, watched_ms) {
        return Ok(());
    }
    let finished = server::finished(&v, watched_ms, completed);
    models::record_view(&ctx.db, &v.id, Viewer::User(&user.id), watched_ms, finished).await.map_err(server::db_err)
}

/// The same for the public page. Signed-in team members are recorded by name; anyone else by the
/// random key their browser keeps.
#[server(prefix = "/api/public", endpoint = "record_view")]
pub async fn public_record_view(token: String, viewer_key: String, watched_ms: i64, completed: bool) -> Result<(), ServerFnError> {
    use reel_core::models::{self, Viewer};
    let ctx = server::ctx()?;
    let v = server::public_video_by_token(&ctx, &token).await?;
    let watched_ms = server::watched(&v, watched_ms);
    if !server::counts_as_view(&v, watched_ms) {
        return Ok(());
    }
    let finished = server::finished(&v, watched_ms, completed);
    let member = server::signed_in_viewer().await;
    let viewer = match &member {
        Some(u) if v.is_owned_by(&u.id) => return Ok(()),
        Some(u) => Viewer::User(&u.id),
        None if models::is_valid_viewer_key(&viewer_key) => Viewer::Anonymous(&viewer_key),
        None => return Err(ServerFnError::new("bad viewer key")),
    };
    models::record_view(&ctx.db, &v.id, viewer, watched_ms, finished).await.map_err(server::db_err)
}

/// Who watched: the owner sees names; everyone else only the count (on the video page).
#[server(prefix = "/api/app", endpoint = "list_viewers")]
pub async fn list_viewers(id: String) -> Result<Viewers, ServerFnError> {
    use reel_core::models::{self, Visibility};
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    if !v.is_owned_by(&user.id) {
        return Err(ServerFnError::new("Only the owner can see who watched"));
    }
    let views = models::list_views(&ctx.db, &v.id).await.map_err(server::db_err)?;
    let total = views.len() as i64;
    let duration = v.duration_ms.filter(|d| *d > 0);
    let team: Vec<TeamViewer> = views
        .into_iter()
        .filter_map(|w| {
            let percent = if w.completed { 100 } else { duration.map_or(0, |d| (w.watched_ms * 100 / d).clamp(0, 100)) };
            Some(TeamViewer { name: w.name?, email: w.email?, percent, completed: w.completed, last_at: w.last_at })
        })
        .collect();
    let not_yet = if v.visibility() == Visibility::Private {
        vec![]
    } else {
        models::not_viewed_by(&ctx.db, &v.id, &v.owner_id).await.map_err(server::db_err)?.into_iter().map(|u| u.name).collect()
    };
    Ok(Viewers { now_ms: reel_core::now_millis(), outside: total - team.len() as i64, total, team, not_yet })
}

// ---------------------------------------------------------------- reactions

#[cfg(feature = "ssr")]
fn reaction_emoji(emoji: &str) -> Result<&'static str, ServerFnError> {
    REACTIONS.iter().copied().find(|e| *e == emoji).ok_or_else(|| ServerFnError::new("Unknown reaction"))
}

#[server(prefix = "/api/app", endpoint = "list_reactions")]
pub async fn list_reactions(id: String) -> Result<Vec<ReactionView>, ServerFnError> {
    use reel_core::models::{self, Reactor};
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    let rs = models::list_reactions(&ctx.db, &v.id).await.map_err(server::db_err)?;
    Ok(rs.into_iter().map(|r| server::reaction_view(r, Some(Reactor::User(&user.id)))).collect())
}

#[server(prefix = "/api/app", endpoint = "add_reaction")]
pub async fn add_reaction(id: String, emoji: String, timestamp_ms: Option<i64>) -> Result<ReactionView, ServerFnError> {
    use reel_core::models::{self, Reactor};
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let v = server::load_visible(&ctx, &user, &id).await?;
    let emoji = reaction_emoji(&emoji)?;
    let by = Reactor::User(&user.id);
    let r = models::add_reaction(&ctx.db, &v.id, by, emoji, timestamp_ms).await.map_err(server::db_err)?;
    Ok(server::reaction_view(r, Some(by)))
}

/// People can take back their own reactions; owners can remove any on their video.
#[server(prefix = "/api/app", endpoint = "remove_reaction")]
pub async fn remove_reaction(reaction_id: String) -> Result<(), ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let r = reel_core::models::get_reaction(&ctx.db, &reaction_id)
        .await
        .map_err(server::db_err)?
        .ok_or_else(|| ServerFnError::new("Reaction not found"))?;
    let v = server::load_visible(&ctx, &user, &r.video_id).await?;
    if r.user_id.as_deref() != Some(user.id.as_str()) && !v.is_owned_by(&user.id) {
        return Err(ServerFnError::new("You can only remove your own reactions"));
    }
    reel_core::models::delete_reaction(&ctx.db, &r.id).await.map_err(server::db_err)
}

#[server(prefix = "/api/public", endpoint = "public_reactions")]
pub async fn public_reactions(token: String, viewer_key: String) -> Result<Vec<ReactionView>, ServerFnError> {
    use reel_core::models::{self, Reactor};
    let ctx = server::ctx()?;
    let v = server::public_video_by_token(&ctx, &token).await?;
    let member = server::signed_in_viewer().await;
    let by = match &member {
        Some(u) => Some(Reactor::User(&u.id)),
        None => models::is_valid_viewer_key(&viewer_key).then_some(Reactor::Guest { key: &viewer_key, name: None }),
    };
    let rs = models::list_reactions(&ctx.db, &v.id).await.map_err(server::db_err)?;
    Ok(rs.into_iter().map(|r| server::reaction_view(r, by)).collect())
}

#[server(prefix = "/api/public", endpoint = "add_public_reaction")]
pub async fn add_public_reaction(
    token: String,
    viewer_key: String,
    name: String,
    emoji: String,
    timestamp_ms: Option<i64>,
) -> Result<ReactionView, ServerFnError> {
    use reel_core::models::{self, Reactor};
    let ctx = server::ctx()?;
    let v = server::public_video_by_token(&ctx, &token).await?;
    let emoji = reaction_emoji(&emoji)?;
    let member = server::signed_in_viewer().await;
    let name = models::clean_guest_name(&name);
    let by = match &member {
        Some(u) => Reactor::User(&u.id),
        None if models::is_valid_viewer_key(&viewer_key) => {
            // Flood protection: per video, 120 reactions from the public link per 10 minutes, 40 from one browser.
            let since = reel_core::now_millis() - 10 * 60 * 1000;
            let (all, mine) = models::recent_guest_reactions(&ctx.db, &v.id, &viewer_key, since).await.map_err(server::db_err)?;
            if all >= 120 || mine >= 40 {
                return Err(ServerFnError::new("That's a lot of reactions. Try again in a few minutes."));
            }
            Reactor::Guest { key: &viewer_key, name: name.as_deref() }
        }
        None => return Err(ServerFnError::new("bad viewer key")),
    };
    let r = models::add_reaction(&ctx.db, &v.id, by, emoji, timestamp_ms).await.map_err(server::db_err)?;
    Ok(server::reaction_view(r, Some(by)))
}

#[server(prefix = "/api/public", endpoint = "remove_public_reaction")]
pub async fn remove_public_reaction(token: String, viewer_key: String, reaction_id: String) -> Result<(), ServerFnError> {
    use reel_core::models::{self, Reactor};
    let ctx = server::ctx()?;
    let v = server::public_video_by_token(&ctx, &token).await?;
    let r = models::get_reaction(&ctx.db, &reaction_id).await.map_err(server::db_err)?;
    let member = server::signed_in_viewer().await;
    let by = match &member {
        Some(u) => Reactor::User(&u.id),
        None => Reactor::Guest { key: &viewer_key, name: None },
    };
    match r {
        Some(r) if r.video_id == v.id && by.made(&r) => models::delete_reaction(&ctx.db, &r.id).await.map_err(server::db_err),
        _ => Err(ServerFnError::new("You can only remove your own reactions")),
    }
}

// ---------------------------------------------------------------- search

/// Transcript search across the videos the user can see.
#[server(prefix = "/api/app", endpoint = "search_videos")]
pub async fn search_videos(q: String) -> Result<Vec<SearchHit>, ServerFnError> {
    let ctx = server::ctx()?;
    let user = server::current_user().await?;
    let hits = reel_core::ai::search_transcripts(&ctx.db, &user.id, &q, 100).await.map_err(server::db_err)?;
    Ok(hits
        .into_iter()
        .map(|(video_id, seg)| SearchHit { snippet: reel_core::ai::snippet(&seg.text, &q), video_id, start_ms: seg.start_ms })
        .collect())
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::server::{counts_as_view, finished, watched};

    fn video(duration_ms: Option<i64>) -> reel_core::models::Video {
        serde_json::from_value(serde_json::json!({
            "id": "abcdefABCDEF", "owner_id": "o", "title": "t", "status": "ready", "visibility": "team",
            "share_token": "x", "source_mime": null, "chunk_count": 0, "duration_ms": duration_ms, "width": null,
            "height": null, "playback_file": null, "playback_mime": null, "thumbnail_file": null, "size_bytes": null,
            "error": null, "created_at": 0, "updated_at": 0, "completed_at": null, "public_comments": false,
            "owner_name": "o", "owner_email": "o@x", "comment_count": 0, "view_count": 0
        }))
        .unwrap()
    }

    #[test]
    fn what_counts_as_a_view() {
        let long = video(Some(120_000));
        assert!(!counts_as_view(&long, 2000) && counts_as_view(&long, 3000));
        let short = video(Some(2500));
        assert!(!counts_as_view(&short, 1000) && counts_as_view(&short, 2000), "half of a very short video is enough");
        assert_eq!(watched(&short, 9_999_999), 2500, "can't watch more than the whole video");
        assert!(finished(&long, 110_000, true) && !finished(&long, 110_000, false));
        assert!(!finished(&long, 5000, true), "skipping to the end isn't watching it all");
    }
}
