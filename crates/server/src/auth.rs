//! Sign in with Google: /auth/login (page), /auth/google (start), /auth/callback, /auth/logout.

use axum::{
    extract::{Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
    Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reel_app::state::AppState;
use reel_core::{auth::AuthError, models, now_secs, sessions};
use serde::Deserialize;

use crate::site::cookie;

const STATE_COOKIE: &str = "gls_oauth";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/login", get(login_page))
        .route("/auth/google", get(google_start))
        .route("/auth/callback", get(callback))
        .route("/auth/logout", get(logout))
}

/// Percent-encodes a URL query component.
pub fn encode_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Only local paths, so the login can't be used to redirect people to another site.
fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\") && !n.starts_with("/auth/") => n.to_string(),
        _ => "/".into(),
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn set_cookie(res: &mut Response, value: String) {
    if let Ok(v) = HeaderValue::from_str(&value) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
}

fn cookie_attrs(state: &AppState, path: &str, max_age: i64) -> String {
    let secure = if state.ctx.config.is_https() { "; Secure" } else { "" };
    format!("; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}")
}

fn login_html(next: &str, error: Option<&str>, domains: &[String]) -> Html<String> {
    let domain_hint = match domains.first() {
        Some(d) => format!("Use your @{} Google account.", escape(d)),
        None => "Use your company Google account.".into(),
    };
    let error = error.map(|e| format!(r#"<div class="login-error">{}</div>"#, escape(e))).unwrap_or_default();
    Html(format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex"><title>Sign in · Gigaleads Share</title>
<link rel="stylesheet" href="/pkg/reel.css"><link rel="icon" type="image/svg+xml" href="/assets/favicon.svg"></head>
<body><main class="login-page"><div class="login-card">
<span class="logo"><span class="logo-mark"><span class="logo-dot"></span></span><span class="logo-word">Gigaleads<span class="logo-sub"> Share</span></span></span>
<h1>Sign in</h1><p class="login-sub">{domain_hint}</p>{error}
<a class="btn primary lg block" href="/auth/google?next={next}">Continue with Google</a>
<p class="login-foot">Record your screen, share the link, get feedback.</p>
</div></main></body></html>"#,
        next = encode_component(next),
    ))
}

#[derive(Deserialize)]
struct LoginQuery {
    next: Option<String>,
    error: Option<String>,
}

async fn login_page(State(state): State<AppState>, Query(q): Query<LoginQuery>) -> Response {
    if state.ctx.google.is_none() {
        return Redirect::to("/").into_response();
    }
    let msg = q.error.as_deref().map(|e| match e {
        "cancelled" => "Sign-in was cancelled.",
        "expired" => "That sign-in link expired. Please try again.",
        _ => "Sign-in didn't work. Please try again.",
    });
    login_html(&safe_next(q.next.as_deref()), msg, &state.ctx.config.allowed_email_domains).into_response()
}

fn random_token() -> String {
    URL_SAFE_NO_PAD.encode((0..16).map(|_| rand::random::<u8>()).collect::<Vec<u8>>())
}

/// Starts the Google flow. The state, nonce and return path travel in a signed, short-lived cookie.
async fn google_start(State(state): State<AppState>, Query(q): Query<LoginQuery>) -> Response {
    let Some(google) = state.ctx.google.clone() else { return Redirect::to("/").into_response() };
    let (st, nonce, next) = (random_token(), random_token(), safe_next(q.next.as_deref()));
    let payload = URL_SAFE_NO_PAD.encode(format!("{st}|{nonce}|{next}"));
    let exp = now_secs() + 600;
    let sig = state.ctx.signer.sign(&format!("oauth:{payload}"), exp);
    let mut res = Redirect::to(&google.authorize_url(&st, &nonce)).into_response();
    set_cookie(&mut res, format!("{STATE_COOKIE}={payload}.{exp}.{sig}{}", cookie_attrs(&state, "/auth", 600)));
    res
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn read_state(state: &AppState, req: &Request) -> Option<(String, String, String)> {
    let raw = cookie(req, STATE_COOKIE)?;
    let mut parts = raw.splitn(3, '.');
    let (payload, exp, sig) = (parts.next()?, parts.next()?.parse::<i64>().ok()?, parts.next()?);
    if !state.ctx.signer.verify(&format!("oauth:{payload}"), exp, sig, now_secs()) {
        return None;
    }
    let decoded = String::from_utf8(URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let mut f = decoded.splitn(3, '|');
    Some((f.next()?.to_string(), f.next()?.to_string(), f.next()?.to_string()))
}

async fn callback(State(state): State<AppState>, Query(q): Query<CallbackQuery>, req: Request) -> Response {
    let Some(google) = state.ctx.google.clone() else { return Redirect::to("/").into_response() };
    let domains = state.ctx.config.allowed_email_domains.clone();
    if q.error.is_some() {
        return Redirect::to("/auth/login?error=cancelled").into_response();
    }
    let Some((expected_state, nonce, next)) = read_state(&state, &req) else {
        return Redirect::to("/auth/login?error=expired").into_response();
    };
    let (Some(code), Some(got_state)) = (q.code, q.state) else {
        return Redirect::to("/auth/login?error=failed").into_response();
    };
    if got_state != expected_state {
        return Redirect::to("/auth/login?error=expired").into_response();
    }
    let identity = match google.finish(&code, &nonce).await {
        Ok(i) if state.ctx.auth.domain_allowed(&i.email) => i,
        Ok(i) => return forbidden(&next, &i.email, &domains),
        Err(AuthError::Forbidden(email)) => return forbidden(&next, &email, &domains),
        Err(e) => {
            tracing::warn!("Google sign-in failed: {e}");
            return Redirect::to("/auth/login?error=failed").into_response();
        }
    };
    let user = match models::upsert_user(&state.ctx.db, &identity.email, identity.name.as_deref()).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!("user upsert failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response();
        }
    };
    let token = match sessions::create(&state.ctx.db, &user.id).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("session create failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response();
        }
    };
    tracing::info!(email = %user.email, "signed in");
    let mut res = Redirect::to(&next).into_response();
    set_cookie(&mut res, format!("{}={token}{}", sessions::COOKIE, cookie_attrs(&state, "/", sessions::LIFETIME_MS / 1000)));
    set_cookie(&mut res, format!("{STATE_COOKIE}={}", cookie_attrs(&state, "/auth", 0)));
    res
}

fn forbidden(next: &str, email: &str, domains: &[String]) -> Response {
    tracing::warn!(%email, "sign-in refused: domain not allowed");
    let allowed = domains.iter().map(|d| format!("@{d}")).collect::<Vec<_>>().join(" or ");
    let msg = format!("{email} can't use Gigaleads Share. Sign in with your {allowed} account.");
    (StatusCode::FORBIDDEN, login_html(next, Some(&msg), domains)).into_response()
}

async fn logout(State(state): State<AppState>, req: Request) -> Response {
    if let Some(token) = cookie(&req, sessions::COOKIE) {
        let _ = sessions::delete(&state.ctx.db, &token).await;
    }
    let target = if state.ctx.google.is_some() { "/auth/login" } else { "/" };
    let mut res = Redirect::to(target).into_response();
    set_cookie(&mut res, format!("{}={}", sessions::COOKIE, cookie_attrs(&state, "/", 0)));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_is_always_local() {
        assert_eq!(safe_next(Some("/v/abc?t=4")), "/v/abc?t=4");
        for bad in ["https://evil.example", "//evil.example", "/\\evil.example", "/auth/logout", ""] {
            assert_eq!(safe_next(Some(bad)), "/", "{bad}");
        }
        assert_eq!(safe_next(None), "/");
        assert_eq!(encode_component("/v/a?t=4&x=é"), "%2Fv%2Fa%3Ft%3D4%26x%3D%C3%A9");
        assert_eq!(escape("<b>\"x\"</b>"), "&lt;b&gt;&quot;x&quot;&lt;/b&gt;");
    }
}
