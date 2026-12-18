pub mod comments;
pub mod edit;
pub mod engage;
pub mod library;
pub mod overview;
pub mod record;
pub mod share;
pub mod shell;
pub mod video;

use leptos::prelude::*;
use leptos_meta::Title;

use crate::ui::{Avatar, Icon};

/// Runs `f` after `delay`, unless the page that asked has closed by then (polling a closed
/// page's data would crash the app).
pub fn after(delay: std::time::Duration, f: impl FnOnce() + 'static) {
    let alive = RwSignal::new(());
    set_timeout(
        move || {
            if !alive.is_disposed() {
                f()
            }
        },
        delay,
    );
}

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

/// Reaction and comment markers for the player's bar (set by `Engagement`).
#[derive(Clone, Copy)]
pub struct PlayerMarks(pub RwSignal<Vec<engage::Mark>>);

/// Chapters, which split the player's progress bar.
#[derive(Clone, Copy)]
pub struct PlayerChapters(pub Signal<Vec<crate::api::AiChapter>>);

fn clock_text(secs: f64) -> String {
    let t = if secs.is_finite() { secs.max(0.0) as i64 } else { 0 };
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

const SPEEDS: [f64; 6] = [1.0, 1.25, 1.5, 1.75, 2.0, 0.75];

/// The video player, or a placeholder while the recording is being finished.
/// Reports playback time to a `PlayerClock` in context (for the transcript highlight), shows
/// `PlayerChapters` as sections of the progress bar and `PlayerMarks` above it.
#[component]
pub fn Player(
    src: Option<String>,
    poster: Option<String>,
    status: String,
    #[prop(default = None)] captions: Option<String>,
    #[prop(default = None)] captions_lang: Option<String>,
    /// Known length, used until the browser has read the file's own.
    #[prop(default = None)]
    duration_ms: Option<i64>,
    /// Told how much has been watched (ms, reached the end): after a few seconds of watching,
    /// every few seconds after that, and on pause, end, or leaving the page.
    #[prop(default = None)]
    on_watch: Option<Callback<(i64, bool)>>,
) -> impl IntoView {
    use leptos::html;
    use wasm_bindgen::JsCast;

    let clock = use_context::<overview::PlayerClock>();
    let marks = use_context::<PlayerMarks>();
    let chapters = use_context::<PlayerChapters>();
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
    let Some(src) = src else {
        return match status.as_str() {
            "failed" => view! {
                <div class="pframe placeholder">
                    <div class="ph-icon danger"><Icon name="alert" size=22/></div>
                    <p class="ph-title">"This recording couldn't be processed"</p>
                    <p class="ph-sub">"The upload may have been interrupted. Try recording again."</p>
                </div>
            }
            .into_any(),
            _ => view! {
                <div class="pframe placeholder">
                    <div class="spinner"></div>
                    <p class="ph-title">"Finishing up your video…"</p>
                    <p class="ph-sub">"This only takes a few seconds."</p>
                </div>
            }
            .into_any(),
        };
    };

    let video_ref = NodeRef::<html::Video>::new();
    let frame_ref = NodeRef::<html::Div>::new();
    let scrub_ref = NodeRef::<html::Div>::new();
    let playing = RwSignal::new(false);
    let started = RwSignal::new(false);
    let cur = RwSignal::new(0.0f64);
    let dur = RwSignal::new(duration_ms.map(|d| d as f64 / 1000.0).unwrap_or(0.0));
    let muted = RwSignal::new(false);
    let volume = RwSignal::new(1.0f64);
    let rate = RwSignal::new(1.0f64);
    let cc_on = RwSignal::new(false);
    let full = RwSignal::new(false);
    let idle = RwSignal::new(false);
    let dragging = RwSignal::new(false);
    let hover = RwSignal::new(None::<f64>);
    let wake_n = StoredValue::new(0u32);
    // Chapters and markers come from data fetched in the browser: draw them once hydrated.
    let mounted = RwSignal::new(false);
    Effect::new(move |_| mounted.set(true));
    let has_captions = captions.is_some();

    let video = move || video_ref.get_untracked();
    let toggle_play = move || {
        if let Some(v) = video() {
            if v.paused() {
                let _ = v.play();
            } else {
                let _ = v.pause();
            }
        }
    };
    let seek_to = move |secs: f64| {
        if let Some(v) = video() {
            let d = dur.get_untracked();
            let t = if d > 0.0 { secs.clamp(0.0, d) } else { secs.max(0.0) };
            v.set_current_time(t);
            cur.set(t);
        }
    };
    let wake = move || {
        idle.set(false);
        let n = wake_n.get_value().wrapping_add(1);
        wake_n.set_value(n);
        set_timeout(
            move || {
                if wake_n.try_get_value() == Some(n) && playing.try_get_untracked() == Some(true) && dragging.try_get_untracked() == Some(false) {
                    idle.try_set(true);
                }
            },
            std::time::Duration::from_millis(2500),
        );
    };
    let pct_at = move |client_x: i32| -> Option<f64> {
        let el = scrub_ref.get_untracked()?;
        let r = el.get_bounding_client_rect();
        (r.width() > 0.0).then(|| ((client_x as f64 - r.left()) / r.width()).clamp(0.0, 1.0))
    };
    let set_cc = move |on: bool| {
        cc_on.set(on);
        if let Some(v) = video() {
            let tracks = v.text_tracks();
            if let Some(tracks) = tracks {
                for i in 0..tracks.length() {
                    if let Some(t) = tracks.get(i) {
                        t.set_mode(if on { web_sys::TextTrackMode::Showing } else { web_sys::TextTrackMode::Hidden });
                    }
                }
            }
        }
    };
    let toggle_full = move || {
        if document().fullscreen_element().is_some() {
            document().exit_fullscreen();
        } else if let Some(f) = frame_ref.get_untracked() {
            let _ = f.request_fullscreen();
        }
    };
    let toggle_pip = move || {
        let Some(v) = video() else { return };
        let document = document();
        let doc: &wasm_bindgen::JsValue = document.as_ref();
        let in_pip = js_sys::Reflect::get(doc, &"pictureInPictureElement".into()).map(|e| !e.is_null() && !e.is_undefined()).unwrap_or(false);
        let (target, method): (&wasm_bindgen::JsValue, &str) =
            if in_pip { (doc, "exitPictureInPicture") } else { (v.as_ref(), "requestPictureInPicture") };
        if let Ok(f) = js_sys::Reflect::get(target, &method.into()) {
            if let Some(f) = f.dyn_ref::<js_sys::Function>() {
                let _ = f.call0(target);
            }
        }
    };
    let set_muted = move |m: bool| {
        muted.set(m);
        if let Some(v) = video() {
            v.set_muted(m);
        }
    };
    Effect::new(move |_| {
        let handle = window_event_listener(leptos::ev::fullscreenchange, move |_| full.set(document().fullscreen_element().is_some()));
        on_cleanup(move || handle.remove());
    });

    // Progress bar sections: one per chapter (or a single one).
    let sections = move || -> Vec<(f64, f64)> {
        let d = dur.get();
        if d <= 0.0 {
            return vec![(0.0, 1.0)];
        }
        let mut starts: Vec<f64> = if mounted.get() {
            chapters.map(|c| c.0.get().iter().map(|c| c.start_ms as f64 / 1000.0).filter(|s| *s > 0.5 && *s < d - 0.5).collect()).unwrap_or_default()
        } else {
            vec![]
        };
        starts.insert(0, 0.0);
        starts.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        let mut out = Vec::with_capacity(starts.len());
        for (i, s) in starts.iter().enumerate() {
            let e = starts.get(i + 1).copied().unwrap_or(d);
            out.push((*s, e));
        }
        out
    };
    let chapter_title = move || {
        if !mounted.get() {
            return None;
        }
        let t = cur.get() * 1000.0;
        chapters.and_then(|c| c.0.get().into_iter().filter(|c| c.start_ms as f64 <= t + 1.0).last().map(|c| c.title))
    };
    let knob = move || {
        let d = dur.get();
        format!("{:.3}%", if d > 0.0 { (cur.get() / d * 100.0).clamp(0.0, 100.0) } else { 0.0 })
    };

    let on_key = move |ev: leptos::ev::KeyboardEvent| {
        let tag = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|e| e.tag_name().to_ascii_lowercase());
        if matches!(tag.as_deref(), Some("input" | "button" | "select")) && ev.key() == " " {
            return;
        }
        let handled = match ev.key().as_str() {
            " " | "k" | "K" => {
                toggle_play();
                true
            }
            "ArrowLeft" | "j" | "J" => {
                seek_to(cur.get_untracked() - if ev.key() == "ArrowLeft" { 5.0 } else { 10.0 });
                true
            }
            "ArrowRight" | "l" | "L" => {
                seek_to(cur.get_untracked() + if ev.key() == "ArrowRight" { 5.0 } else { 10.0 });
                true
            }
            "m" | "M" => {
                set_muted(!muted.get_untracked());
                true
            }
            "f" | "F" => {
                toggle_full();
                true
            }
            "c" | "C" if has_captions => {
                set_cc(!cc_on.get_untracked());
                true
            }
            _ => false,
        };
        if handled {
            ev.prevent_default();
            wake();
        }
    };

    view! {
        <div
            class="pframe"
            class:idle=move || idle.get()
            node_ref=frame_ref
            tabindex="0"
            role="region"
            aria-label="Video player"
            on:pointermove=move |_| wake()
            on:keydown=on_key
        >
            <video
                class="player"
                node_ref=video_ref
                preload="metadata"
                playsinline
                crossorigin="anonymous"
                src=src
                poster=poster
                on:click=move |_| toggle_play()
                on:dblclick=move |_| toggle_full()
                on:play=move |_| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    playing.set(true);
                    started.set(true);
                    wake();
                }
                on:pause=move |_| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    playing.set(false);
                    idle.set(false);
                    if reported.get_value() > 0 {
                        report(false);
                    }
                }
                on:loadedmetadata=move |ev| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    let el = event_target::<web_sys::HtmlMediaElement>(&ev);
                    if el.duration().is_finite() && el.duration() > 0.0 {
                        dur.set(el.duration());
                    }
                }
                on:durationchange=move |ev| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    let el = event_target::<web_sys::HtmlMediaElement>(&ev);
                    if el.duration().is_finite() && el.duration() > 0.0 {
                        dur.set(el.duration());
                    }
                }
                on:volumechange=move |ev| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    let el = event_target::<web_sys::HtmlMediaElement>(&ev);
                    muted.set(el.muted());
                    volume.set(el.volume());
                }
                on:timeupdate=move |ev| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    let el = event_target::<web_sys::HtmlMediaElement>(&ev);
                    if !dragging.get_untracked() {
                        cur.set(el.current_time());
                    }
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
                on:ended=move |_| {
                    // The element can fire after the page has moved on.
                    if playing.is_disposed() {
                        return;
                    }
                    playing.set(false);
                    idle.set(false);
                    report(true)
                }
            >
                {captions.map(|c| view! {
                    <track kind="captions" src=c srclang=captions_lang.unwrap_or_else(|| "en".into()) label="Captions"/>
                })}
            </video>
            <Show when=move || !started.get()>
                <button class="p-big" aria-label="Play" on:click=move |_| toggle_play()><Icon name="play" size=30/></button>
            </Show>
            <div class="pbar">
                {move || (mounted.get() && dur.get() > 0.0).then(|| {
                    let d = dur.get();
                    marks.map(|m| view! {
                        <div class="p-marks">
                            <For each=move || m.0.get() key=|m| m.key.clone() let:m>
                                <button
                                    class="p-mark"
                                    class:is-comment=m.comment
                                    style:left=format!("{:.2}%", (m.ms as f64 / 1000.0 / d * 100.0).clamp(0.0, 100.0))
                                    aria-label=format!("{} at {}", if m.comment { "Comment" } else { "Reaction" }, clock_text(m.ms as f64 / 1000.0))
                                    on:click=move |_| {
                                        seek_to(m.ms as f64 / 1000.0);
                                        if let Some(v) = video() {
                                            let _ = v.play();
                                        }
                                    }
                                >
                                    {if m.comment {
                                        view! { <Avatar name=m.face.clone() size=24/> }.into_any()
                                    } else {
                                        view! { <span>{m.face.clone()}</span> }.into_any()
                                    }}
                                    {(m.count > 1 && !m.comment).then(|| view! { <span class="tl-count">{m.count}</span> })}
                                    <span class="tl-tip" role="tooltip">
                                        <span class="tl-time">{clock_text(m.ms as f64 / 1000.0)}</span>
                                        {m.lines.iter().map(|l| view! { <span class="tl-line">{l.clone()}</span> }).collect_view()}
                                    </span>
                                </button>
                            </For>
                        </div>
                    })
                })}
                <div
                    class="p-scrub"
                    class:dragging=move || dragging.get()
                    node_ref=scrub_ref
                    role="slider"
                    tabindex="0"
                    aria-label="Seek"
                    aria-valuemin="0"
                    aria-valuemax=move || format!("{:.0}", dur.get())
                    aria-valuenow=move || format!("{:.0}", cur.get())
                    aria-valuetext=move || format!("{} of {}", clock_text(cur.get()), clock_text(dur.get()))
                    on:pointerdown=move |ev| {
                        if let Some(p) = pct_at(ev.client_x()) {
                            dragging.set(true);
                            if let Some(el) = scrub_ref.get_untracked() {
                                let _ = el.set_pointer_capture(ev.pointer_id());
                            }
                            cur.set(p * dur.get_untracked());
                        }
                    }
                    on:pointermove=move |ev| {
                        let p = pct_at(ev.client_x());
                        hover.set(p);
                        if dragging.get_untracked() {
                            if let Some(p) = p {
                                cur.set(p * dur.get_untracked());
                            }
                        }
                    }
                    on:pointerup=move |ev| {
                        if dragging.get_untracked() {
                            dragging.set(false);
                            if let Some(p) = pct_at(ev.client_x()) {
                                seek_to(p * dur.get_untracked());
                            }
                        }
                    }
                    on:pointerleave=move |_| hover.set(None)
                >
                    {move || {
                        let d = dur.get().max(0.001);
                        let t = cur.get();
                        sections()
                            .into_iter()
                            .map(|(s, e)| {
                                let fill = ((t - s) / (e - s).max(0.001)).clamp(0.0, 1.0) * 100.0;
                                let current = t >= s && t < e;
                                view! {
                                    <span class="p-seg" class:current=current style:flex-grow=format!("{:.4}", (e - s) / d)>
                                        <span class="p-fill" style:width=format!("{fill:.2}%")></span>
                                    </span>
                                }
                            })
                            .collect_view()
                    }}
                    <span class="p-knob" style:left=knob></span>
                    {move || hover.get().map(|p| view! {
                        <span class="p-hover" style:left=format!("{:.2}%", p * 100.0)>{clock_text(p * dur.get())}</span>
                    })}
                </div>
                <div class="p-row">
                    <button class="p-btn" aria-label=move || if playing.get() { "Pause" } else { "Play" } on:click=move |_| toggle_play()>
                        {move || if playing.get() { view! { <Icon name="pause" size=20/> } } else { view! { <Icon name="play" size=20/> } }}
                    </button>
                    <span class="p-time">{move || clock_text(cur.get())}" "<span>"/ "{move || clock_text(dur.get())}</span></span>
                    {move || chapter_title().map(|t| view! { <span class="p-chapter">{t}</span> })}
                    <span class="p-spacer"></span>
                    <button
                        class="p-btn p-speed"
                        aria-label=move || format!("Playback speed: {}×", rate.get())
                        on:click=move |_| {
                            let i = SPEEDS.iter().position(|s| (*s - rate.get_untracked()).abs() < 0.01).unwrap_or(0);
                            let next = SPEEDS[(i + 1) % SPEEDS.len()];
                            rate.set(next);
                            if let Some(v) = video() {
                                v.set_playback_rate(next);
                            }
                        }
                    >
                        {move || format!("{}×", rate.get())}
                    </button>
                    {has_captions.then(|| view! {
                        <button class="p-btn" aria-label="Captions" aria-pressed=move || cc_on.get().to_string() on:click=move |_| set_cc(!cc_on.get_untracked())>
                            <Icon name="captions" size=20/>
                        </button>
                    })}
                    <span class="p-vol">
                        <button class="p-btn" aria-label=move || if muted.get() { "Unmute" } else { "Mute" } on:click=move |_| set_muted(!muted.get_untracked())>
                            {move || if muted.get() || volume.get() == 0.0 { view! { <Icon name="volume-x" size=20/> } } else { view! { <Icon name="volume" size=20/> } }}
                        </button>
                        <input
                            type="range"
                            min="0"
                            max="1"
                            step="0.05"
                            aria-label="Volume"
                            prop:value=move || if muted.get() { 0.0 } else { volume.get() }
                            on:input=move |ev| {
                                let v: f64 = event_target_value(&ev).parse().unwrap_or(1.0);
                                if let Some(el) = video() {
                                    el.set_volume(v);
                                    el.set_muted(v == 0.0);
                                }
                            }
                        />
                    </span>
                    <button class="p-btn" aria-label="Picture in picture" on:click=move |_| toggle_pip()><Icon name="pip" size=20/></button>
                    <button class="p-btn" aria-label=move || if full.get() { "Exit full screen" } else { "Full screen" } on:click=move |_| toggle_full()>
                        {move || if full.get() { view! { <Icon name="minimize" size=20/> } } else { view! { <Icon name="maximize" size=20/> } }}
                    </button>
                </div>
            </div>
        </div>
    }
    .into_any()
}
