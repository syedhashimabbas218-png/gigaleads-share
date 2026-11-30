pub mod comments;
pub mod library;
pub mod overview;
pub mod record;
pub mod share;
pub mod shell;
pub mod video;

use leptos::prelude::*;
use leptos_meta::Title;

use crate::ui::Icon;

pub fn err_text(e: ServerFnError) -> String {
    match e {
        ServerFnError::ServerError(m) => m,
        other => other.to_string(),
    }
}

#[component]
pub fn NotFound() -> impl IntoView {
    #[cfg(feature = "ssr")]
    if let Some(res) = use_context::<leptos_axum::ResponseOptions>() {
        res.set_status(axum::http::StatusCode::NOT_FOUND);
    }
    view! {
        <Title text="Not found"/>
        <div class="center-page">
            <div class="empty">
                <div class="empty-icon"><Icon name="film" size=28/></div>
                <h2>"This page doesn't exist"</h2>
                <p>"The link may be wrong, or the video was deleted."</p>
                <a class="btn" href="/">"Go to your library"</a>
            </div>
        </div>
    }
}

/// The video player, or a placeholder while the recording is being finished.
/// Reports playback time to a `PlayerClock` in context (for the transcript highlight).
#[component]
pub fn Player(
    src: Option<String>,
    poster: Option<String>,
    status: String,
    #[prop(default = None)] captions: Option<String>,
    #[prop(default = None)] captions_lang: Option<String>,
) -> impl IntoView {
    let clock = use_context::<overview::PlayerClock>();
    match (src, status.as_str()) {
        (Some(src), _) => view! {
            <video
                class="player"
                controls
                preload="metadata"
                playsinline
                crossorigin="anonymous"
                src=src
                poster=poster
                on:timeupdate=move |ev| {
                    if let Some(c) = clock {
                        c.0.set(event_target::<web_sys::HtmlMediaElement>(&ev).current_time());
                    }
                }
            >
                {captions.map(|c| view! {
                    <track kind="captions" src=c srclang=captions_lang.unwrap_or_else(|| "en".into()) label="Captions"/>
                })}
            </video>
        }
        .into_any(),
        (None, "failed") => view! {
            <div class="player placeholder">
                <div class="ph-icon danger"><Icon name="alert" size=22/></div>
                <p class="ph-title">"This recording couldn't be processed"</p>
                <p class="ph-sub">"The upload may have been interrupted. Try recording again."</p>
            </div>
        }
        .into_any(),
        (None, _) => view! {
            <div class="player placeholder">
                <div class="spinner"></div>
                <p class="ph-title">"Finishing up your video…"</p>
                <p class="ph-sub">"This only takes a few seconds."</p>
            </div>
        }
        .into_any(),
    }
}
