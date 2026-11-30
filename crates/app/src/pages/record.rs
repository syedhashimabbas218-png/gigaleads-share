use leptos::{prelude::*, task::spawn_local};
use leptos_meta::Title;
use leptos_router::hooks::{use_navigate, use_query_map};
use wasm_bindgen::JsCast;

use super::shell::AppShell;
use crate::{
    recorder::{self, RecState},
    ui::{copy_with_toast, use_toasts, Icon, Logo},
};

fn clock(ms: f64) -> String {
    let t = (ms / 1000.0).floor() as i64;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[component]
pub fn RecordPage() -> impl IntoView {
    // `?popup=1` when opened by the Chrome extension: just the panel, no sidebar.
    let query = use_query_map();
    let popup = Memo::new(move |_| query.read().get("popup").is_some());
    let st = RwSignal::new(RecState { phase: "setup".into(), mic_on: true, ..Default::default() });
    let navigate = use_navigate();

    Effect::new(move |_| {
        let handle = window_event_listener_untyped("reel:recorder", move |ev| {
            if let Some(detail) = ev.unchecked_into::<web_sys::CustomEvent>().detail().as_string() {
                match serde_json::from_str::<RecState>(&detail) {
                    Ok(s) => st.set(s),
                    Err(e) => leptos::logging::warn!("bad recorder event: {e}"),
                }
            }
        });
        recorder::init_recorder();
        on_cleanup(move || handle.remove());
    });

    // In the full app, finishing a recording takes you straight to the video (like Loom).
    Effect::new(move |_| {
        let s = st.get();
        if s.phase == "done" && !popup.get_untracked() {
            if let Some(id) = s.video_id {
                let copied = if s.copied { "&copied=1" } else { "" };
                navigate(&format!("/v/{id}?new=1{copied}"), Default::default());
            }
        }
    });

    view! {
        <Title text="New recording"/>
        {move || {
            if popup.get() {
                view! { <div class="popup-page"><RecorderPanel st popup=true/></div> }.into_any()
            } else {
                view! {
                    <AppShell>
                        <div class="record-page"><RecorderPanel st popup=false/></div>
                    </AppShell>
                }
                .into_any()
            }
        }}
    }
}

#[component]
fn RecorderPanel(st: RwSignal<RecState>, popup: bool) -> impl IntoView {
    let phase = Memo::new(move |_| st.read().phase.clone());
    let toasts = use_toasts();

    let set_camera = move |on: bool| {
        let id = st.get_untracked().camera_id;
        spawn_local(async move {
            let _ = recorder::set_camera(on, id).await;
        });
    };
    let set_mic = move |on: bool| {
        let id = st.get_untracked().mic_id;
        spawn_local(async move {
            let _ = recorder::set_microphone(on, id).await;
        });
    };
    let start = move |_| {
        spawn_local(async move {
            let _ = recorder::start_recording(String::new()).await;
        });
    };
    let stop = move |_| {
        spawn_local(async move {
            let _ = recorder::stop_recording().await;
        })
    };
    let cancel = move |_| {
        spawn_local(async move {
            let _ = recorder::cancel_recording().await;
        })
    };

    let device_options = move |kind: &'static str| {
        st.read()
            .devices
            .iter()
            .filter(|d| d.kind == kind)
            .map(|d| view! { <option value=d.id.clone()>{d.label.clone()}</option> })
            .collect_view()
    };

    let setup = move || {
        let cam_on = move || st.read().camera_on;
        let mic_on = move || st.read().mic_on;
        view! {
            <div class="segmented" role="radiogroup" aria-label="What to record">
                <button role="radio" class:active=cam_on aria-checked=move || cam_on().to_string() on:click=move |_| if !cam_on() { set_camera(true) }>
                    <Icon name="video" size=16/>
                    "Screen + Cam"
                </button>
                <button role="radio" class:active=move || !cam_on() aria-checked=move || (!cam_on()).to_string() on:click=move |_| if cam_on() { set_camera(false) }>
                    <Icon name="monitor" size=16/>
                    "Screen only"
                </button>
            </div>
            <div class="device" class:off=move || !cam_on()>
                <span class="device-icon">{move || view! { <Icon name=if cam_on() { "video" } else { "video-off" }/> }}</span>
                <select
                    aria-label="Camera"
                    disabled=move || !cam_on()
                    prop:value=move || st.read().camera_id.clone()
                    on:change=move |ev| {
                        let id = event_target_value(&ev);
                        spawn_local(async move {
                            let _ = recorder::set_camera(true, id).await;
                        });
                    }
                >
                    <option value="">{move || if cam_on() { "Default camera" } else { "No camera" }}</option>
                    {move || device_options("camera")}
                </select>
                <button class="pill-toggle" class:on=cam_on aria-label="Camera on/off" on:click=move |_| set_camera(!cam_on())>
                    {move || if cam_on() { "On" } else { "Off" }}
                </button>
            </div>
            <div class="device" class:off=move || !mic_on()>
                <span class="device-icon">{move || view! { <Icon name=if mic_on() { "mic" } else { "mic-off" }/> }}</span>
                <select
                    aria-label="Microphone"
                    disabled=move || !mic_on()
                    prop:value=move || st.read().mic_id.clone()
                    on:change=move |ev| {
                        let id = event_target_value(&ev);
                        spawn_local(async move {
                            let _ = recorder::set_microphone(true, id).await;
                        });
                    }
                >
                    <option value="">{move || if mic_on() { "Default microphone" } else { "No microphone" }}</option>
                    {move || device_options("mic")}
                </select>
                <button class="pill-toggle" class:on=mic_on aria-label="Microphone on/off" on:click=move |_| set_mic(!mic_on())>
                    {move || if mic_on() { "On" } else { "Off" }}
                </button>
            </div>
            <button class="btn record-btn" on:click=start>
                <span class="rec-glyph"></span>
                "Start recording"
            </button>
            <p class="rec-tip">
                <Icon name="info" size=14/>
                <span>"When Chrome asks what to share, pick " <strong>"Entire screen"</strong> " so your camera bubble is in the video."</span>
            </p>
        }
    };

    let live = move || {
        let paused = move || phase.get() == "paused";
        view! {
            <div class="live">
                <div class="live-status">
                    <span class="rec-dot" class:paused=paused></span>
                    <span class="live-label">{move || if paused() { "Paused" } else { "Recording" }}</span>
                </div>
                <div class="live-timer">{move || clock(st.read().elapsed_ms)}</div>
                <div class="control-pill">
                    <button class="cp-stop" title="Stop & get link" aria-label="Stop & get link" on:click=stop>
                        <span></span>
                    </button>
                    <span class="cp-time">{move || clock(st.read().elapsed_ms)}</span>
                    <button
                        class="cp-btn"
                        title=move || if paused() { "Resume" } else { "Pause" }
                        aria-label=move || if paused() { "Resume" } else { "Pause" }
                        on:click=move |_| if paused() { recorder::resume_recording() } else { recorder::pause_recording() }
                    >
                        {move || view! { <Icon name=if paused() { "play" } else { "pause" }/> }}
                    </button>
                    <span class="cp-sep"></span>
                    <button class="cp-btn" title="Discard" aria-label="Discard" on:click=cancel>
                        <Icon name="trash"/>
                    </button>
                </div>
                <div class="upload-line" class:offline=move || st.read().offline>
                    {move || {
                        let s = st.read();
                        if s.offline {
                            view! {
                                <Icon name="alert" size=14/>
                                <span>{format!("Connection lost. {}s waiting to upload; keep going, we'll retry", s.pending * 2)}</span>
                            }
                            .into_any()
                        } else {
                            view! {
                                <Icon name="cloud" size=14/>
                                <span>{format!("Saved as you go · {}s uploaded", s.uploaded * 2)}</span>
                            }
                            .into_any()
                        }
                    }}
                </div>
                <p class="live-hint">"Switch to what you're recording. You can stop from the camera bubble too."</p>
            </div>
        }
    };

    let body = move || match phase.get().as_str() {
        "starting" => view! {
            <div class="panel-center">
                <div class="spinner"></div>
                <p class="pc-title">"Choose what to share"</p>
                <p class="pc-sub">"Pick a screen, window or tab in Chrome's dialog."</p>
            </div>
        }
        .into_any(),
        "countdown" => view! {
            <div class="panel-center">
                <div class="countdown-ring">{move || st.read().countdown}</div>
                <p class="pc-sub">"Recording starts in a moment…"</p>
                <button class="btn ghost" on:click=cancel>"Cancel"</button>
            </div>
        }
        .into_any(),
        "recording" | "paused" => live().into_any(),
        "finishing" => view! {
            <div class="panel-center">
                <div class="spinner"></div>
                <p class="pc-title">"Finishing up…"</p>
                <p class="pc-sub">
                    {move || {
                        let n = st.read().pending;
                        if n > 0 { format!("Uploading the last {} second(s)", n * 2) } else { "Almost there".into() }
                    }}
                </p>
            </div>
        }
        .into_any(),
        "done" => {
            let url = Signal::derive(move || st.read().url.clone().unwrap_or_default());
            view! {
                <div class="panel-center">
                    <div class="done-badge"><Icon name="check" size=26/></div>
                    <p class="pc-title">"Your video is ready"</p>
                    <div class="copy-field">
                        <input readonly prop:value=move || url.get()/>
                        <button class="btn primary" on:click=move |_| copy_with_toast(url.get_untracked(), toasts, "Link copied")>
                            <Icon name="copy" size=15/>
                            "Copy"
                        </button>
                    </div>
                    <div class="row-actions">
                        <a class="btn" href=move || url.get() target=if popup { "_blank" } else { "_self" }>
                            <Icon name="external" size=15/>
                            "Open video"
                        </a>
                        <button class="btn ghost" on:click=move |_| recorder::reset_recorder()>
                            <Icon name="restart" size=15/>
                            "Record another"
                        </button>
                    </div>
                </div>
            }
            .into_any()
        }
        "error" => view! {
            <div class="panel-center">
                <div class="done-badge danger"><Icon name="alert" size=24/></div>
                <p class="pc-title">"Something went wrong"</p>
                <button class="btn" on:click=move |_| recorder::reset_recorder()>"Try again"</button>
            </div>
        }
        .into_any(),
        _ => setup().into_any(),
    };

    view! {
        <div class="rec-panel" class:popup=popup>
            <div class="rec-head">
                <Logo/>
                <span class="rec-head-sub">"New recording"</span>
            </div>
            {move || st.read().message.clone().map(|m| view! {
                <div class="notice"><Icon name="info" size=15/><span>{m}</span></div>
            })}
            {body}
        </div>
    }
}
