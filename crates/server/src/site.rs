//! Decides what each request may reach, and who is making it.
//!
//! | Part   | Paths                                          | Access                        |
//! |--------|------------------------------------------------|-------------------------------|
//! | app    | everything else (library, recorder, API)       | signed-in team member         |
//! | watch  | /s/*, /api/public/*, /pkg/*, /assets/*         | anyone (public share pages)   |
//! | media  | /m/* (video files)                             | signed, expiring URL          |
//!
//! With one hostname (production: share.gigaleads.nl) the part is chosen by path. With three
//! hostnames (local dev: app./watch./media.localhost) it's chosen by host, and each host serves
//! only its own part.

use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode},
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

pub fn classify(config: &Config, host: &str, path: &str) -> Option<Site> {
    let host = host.to_lowercase();
    if config.single_host() {
        if host != Config::host_of(&config.app_origin) {
            return None;
        }
        return Some(if path.starts_with("/m/") {
            Site::Media
        } else if watch_allows(path) {
            Site::Watch
        } else {
            Site::App
        });
    }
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

    let Some(site) = classify(config, &host, &path) else {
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

    if site == Site::App && !is_static(&path) && !path.starts_with("/auth/") {
        // Changes (POST/PUT/DELETE) must come from our own pages: blocks cross-site requests that
        // would ride on the session cookie.
        if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
            if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
                if origin != config.app_origin {
                    tracing::warn!(%path, %origin, "blocked cross-site request");
                    return (StatusCode::FORBIDDEN, "Cross-site request blocked").into_response();
                }
            }
        }
        let user = if state.ctx.auth.is_google() {
            let token = cookie(&req, reel_core::sessions::COOKIE);
            match token {
                Some(t) => match reel_core::sessions::user_for(&state.ctx.db, &t).await {
                    Ok(Some(u)) => u,
                    Ok(None) => return login_required(&req),
                    Err(e) => {
                        tracing::error!("session lookup failed: {e}");
                        return (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response();
                    }
                },
                None => return login_required(&req),
            }
        } else {
            let token = req.headers().get(ACCESS_JWT_HEADER).and_then(|v| v.to_str().ok());
            let identity = match state.ctx.auth.identify(token).await {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!(%path, "rejected request: {e}");
                    return unauthorized(&path, &e.to_string());
                }
            };
            match models::upsert_user(&state.ctx.db, &identity.email, None).await {
                Ok(u) => u,
                Err(e) => {
                    tracing::error!("user lookup failed: {e}");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response();
                }
            }
        };
        req.extensions_mut().insert(CurrentUser { id: user.id, email: user.email, name: user.name });
    }

    // On the public page's API, note who's watching if they're a signed-in team member, so their
    // views and reactions show under their name. Same-site requests only.
    if site == Site::Watch && path.starts_with("/api/public/") && state.ctx.auth.is_google() {
        let origin = req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok());
        if origin.is_none_or(|o| o == config.watch_origin) {
            if let Some(token) = cookie(&req, reel_core::sessions::COOKIE) {
                if let Ok(Some(u)) = reel_core::sessions::user_for(&state.ctx.db, &token).await {
                    let viewer = CurrentUser { id: u.id, email: u.email, name: u.name };
                    req.extensions_mut().insert(reel_core::auth::SignedInViewer(viewer));
                }
            }
        }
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

/// Reads one cookie from the request.
pub fn cookie(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

/// Not signed in: pages go to the login screen (and come back afterwards); API calls get 401.
fn login_required(req: &Request) -> Response {
    let path = req.uri().path();
    if path.starts_with("/api/") {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "not signed in" }))).into_response();
    }
    let next = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
    Redirect::to(&format!("/auth/login?next={}", crate::auth::encode_component(next))).into_response()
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

    fn config(app: &str, watch: &str, media: &str) -> Config {
        std::env::set_var("AUTH_MODE", "dev");
        let mut c = Config::from_env().unwrap();
        c.app_origin = app.into();
        c.watch_origin = watch.into();
        c.media_origin = media.into();
        c
    }

    #[test]
    fn single_host_routes_by_path() {
        let c = config("https://share.gigaleads.nl", "https://share.gigaleads.nl", "https://share.gigaleads.nl");
        assert!(c.single_host());
        let h = "share.gigaleads.nl";
        assert_eq!(classify(&c, h, "/"), Some(Site::App));
        assert_eq!(classify(&c, h, "/v/abc"), Some(Site::App));
        assert_eq!(classify(&c, h, "/api/app/list_videos"), Some(Site::App));
        assert_eq!(classify(&c, h, "/auth/login"), Some(Site::App));
        assert_eq!(classify(&c, h, "/s/token"), Some(Site::Watch));
        assert_eq!(classify(&c, h, "/api/public/public_video"), Some(Site::Watch));
        assert_eq!(classify(&c, h, "/pkg/reel.wasm"), Some(Site::Watch));
        assert_eq!(classify(&c, h, "/m/abc/video.mp4"), Some(Site::Media));
        assert_eq!(classify(&c, "evil.example", "/"), None);

        let multi = config("http://app.localhost:3000", "http://watch.localhost:3000", "http://media.localhost:3000");
        assert!(!multi.single_host());
        assert_eq!(classify(&multi, "watch.localhost:3000", "/"), Some(Site::Watch));
        assert_eq!(classify(&multi, "app.localhost:3000", "/s/x"), Some(Site::App));
    }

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
