pub mod comments;
pub mod engage;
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
    /// Told how much has been watched (ms, reached the end): after a few seconds of watching,
    /// every few seconds after that, and on pause, end, or leaving the page.
    #[prop(default = None)]
    on_watch: Option<Callback<(i64, bool)>>,
) -> impl IntoView {
    let clock = use_context::<overview::PlayerClock>();
    // Seconds of the video seen on this page (each counted once, however often it's replayed).
    let seen = StoredValue::new(std::collections::HashSet::<u32>::new());
    let reported = StoredValue::new(0usize);
    let report = move |completed: bool| {
        if let Some(cb) = on_watch {
            let n = seen.with_value(|s| s.len());
            if completed || n > reported.get_value() {
                reported.set_value(n);
                cb.run((n as i64 * 1000, completed));
            }
        }
    };
    if on_watch.is_some() {
        Effect::new(move |_| {
            let handle = window_event_listener(leptos::ev::visibilitychange, move |_| {
                if document().visibility_state() == web_sys::VisibilityState::Hidden && reported.get_value() > 0 {
                    report(false);
                }
            });
            on_cleanup(move || handle.remove());
        });
    }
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
                    let el = event_target::<web_sys::HtmlMediaElement>(&ev);
                    if let Some(c) = clock {
                        c.0.set(el.current_time());
                    }
                    if on_watch.is_some() && !el.paused() && !el.seeking() {
                        seen.update_value(|s| {
                            s.insert(el.current_time() as u32);
                        });
                        let (n, last) = (seen.with_value(|s| s.len()), reported.get_value());
                        if (last == 0 && n >= 3) || (last > 0 && n >= last + 5) {
                            report(false);
                        }
                    }
                }
                on:pause=move |_| {
                    if reported.get_value() > 0 {
                        report(false);
                    }
                }
                on:ended=move |_| report(true)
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
