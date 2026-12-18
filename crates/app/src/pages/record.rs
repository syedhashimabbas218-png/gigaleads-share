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
                        <div class="record-page">
                            <div class="page-head">
                                <h1>"New recording"</h1>
                                <p class="muted">"Pick what to capture. Your link is ready the moment you stop."</p>
                            </div>
                            <div class="rec-layout">
                                <Stage st/>
                                <RecorderPanel st popup=false/>
                            </div>
                        </div>
                    </AppShell>
                }
                .into_any()
            }
        }}
    }
}

fn is_live(phase: &str) -> bool {
    matches!(phase, "recording" | "paused")
}

/// The big area next to the settings: what you're about to record, then the live timer.
#[component]
fn Stage(st: RwSignal<RecState>) -> impl IntoView {
    let phase = Memo::new(move |_| st.read().phase.clone());
    view! {
        <section class="rec-stage" class:live=move || is_live(&phase.get()) aria-label="Preview">
            {move || if is_live(&phase.get()) {
                view! { <LiveCard st/> }.into_any()
            } else if phase.get() == "countdown" {
                view! {
                    <div class="rec-stage-text">
                        <div class="countdown-ring">{move || st.read().countdown}</div>
                        <b>"Get ready"</b>
                        <span>"Switch to what you want to show. Recording starts in a moment."</span>
                    </div>
                }.into_any()
            } else {
                let cam = move || st.read().camera_on;
                view! {
                    <div class="rec-stage-text">
                        <Icon name="monitor" size=36/>
                        <b>"Your screen shows here"</b>
                        <span>"After you press Start, Chrome asks which tab, window or screen to share."</span>
                        <Show when=cam>
                            <span class="stage-cam">
                                <Icon name="video" size=14/>
                                "Your camera bubble floats on top. Drag it anywhere; it's recorded with your screen."
                            </span>
                        </Show>
                    </div>
                }.into_any()
            }}
        </section>
    }
}

/// Timer and controls while recording.
#[component]
fn LiveCard(st: RwSignal<RecState>) -> impl IntoView {
    let paused = move || st.read().phase == "paused";
    let stop = move |_| {
        spawn_local(async move {
            let _ = recorder::stop_recording().await;
        })
    };
    let discard = move |_| {
        if window().confirm_with_message("Discard this recording?").unwrap_or(false) {
            spawn_local(async move {
                let _ = recorder::cancel_recording().await;
            })
        }
    };
    let restart = move |_| {
        if window().confirm_with_message("Start over? This recording is discarded.").unwrap_or(false) {
            spawn_local(async move {
                let _ = recorder::cancel_recording().await;
                let _ = recorder::start_recording(String::new()).await;
            })
        }
    };
    let what = move || if st.read().camera_on { "Recording your screen and camera" } else { "Recording your screen" };
    view! {
        <div class="live-card">
            <div class="live-status" class:paused=paused>
                <span class="rec-dot" class:paused=paused></span>
                {move || if paused() { "Paused".to_string() } else { what().to_string() }}
            </div>
            <div class="live-timer" role="timer" aria-live="off">{move || clock(st.read().elapsed_ms)}</div>
            <p class="live-sub">"Switch to the tab you're presenting. This page keeps recording in the background, and so does Chrome's “Stop sharing” bar."</p>
            <div class="live-controls" role="toolbar" aria-label="Recording controls">
                <button class="btn square" title="Discard" aria-label="Discard recording" on:click=discard>
                    <Icon name="trash" size=18/>
                </button>
                <button class="btn square" title="Start over" aria-label="Start over" on:click=restart>
                    <Icon name="restart" size=18/>
                </button>
                <button class="btn" on:click=move |_| if paused() { recorder::resume_recording() } else { recorder::pause_recording() }>
                    {move || if paused() {
                        view! { <Icon name="play" size=18/>"Resume" }.into_any()
                    } else {
                        view! { <Icon name="pause" size=18/>"Pause" }.into_any()
                    }}
                </button>
                <button class="btn stop" on:click=stop>
                    <span class="stop-glyph"></span>
                    "Stop recording"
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
            <p class="live-keys">"Space to pause · Esc to stop"</p>
        </div>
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

    let set_touchup = move |name: &'static str, on: bool| {
        spawn_local(async move {
            let _ = recorder::set_touchup(name, on).await;
        });
    };

    let setup = move || {
        let cam_on = move || st.read().camera_on;
        let mic_on = move || st.read().mic_on;
        let blur = move || st.read().blur;
        let light = move || st.read().light;
        view! {
            <div class="field-label" id="capture-label">"Capture"</div>
            <div class="segmented" role="radiogroup" aria-labelledby="capture-label">
                <button role="radio" class:active=cam_on aria-checked=move || cam_on().to_string() on:click=move |_| if !cam_on() { set_camera(true) }>
                    <Icon name="video" size=16/>
                    "Screen + camera"
                </button>
                <button role="radio" class:active=move || !cam_on() aria-checked=move || (!cam_on()).to_string() on:click=move |_| if cam_on() { set_camera(false) }>
                    <Icon name="monitor" size=16/>
                    "Screen only"
                </button>
            </div>
            <label class="field-label" for="rec-camera">"Camera"</label>
            <div class="device" class:off=move || !cam_on()>
                <span class="device-icon">{move || view! { <Icon name=if cam_on() { "video" } else { "video-off" }/> }}</span>
                <select
                    id="rec-camera"
                    aria-label="Camera"
                    prop:value=move || if cam_on() { st.read().camera_id.clone() } else { "off".to_string() }
                    on:change=move |ev| {
                        let id = event_target_value(&ev);
                        spawn_local(async move {
                            if id == "off" {
                                let _ = recorder::set_camera(false, String::new()).await;
                            } else {
                                let _ = recorder::set_camera(true, id).await;
                            }
                        });
                    }
                >
                    <option value="">"Default camera"</option>
                    {move || device_options("camera")}
                    <option value="off">"No camera"</option>
                </select>
            </div>
            <label class="field-label" for="rec-mic">"Microphone"</label>
            <div class="device" class:off=move || !mic_on()>
                <span class="device-icon">{move || view! { <Icon name=if mic_on() { "mic" } else { "mic-off" }/> }}</span>
                <select
                    id="rec-mic"
                    aria-label="Microphone"
                    prop:value=move || if mic_on() { st.read().mic_id.clone() } else { "off".to_string() }
                    on:change=move |ev| {
                        let id = event_target_value(&ev);
                        if id == "off" {
                            set_mic(false);
                        } else {
                            spawn_local(async move {
                                let _ = recorder::set_microphone(true, id).await;
                            });
                        }
                    }
                >
                    <option value="">"Default microphone"</option>
                    {move || device_options("mic")}
                    <option value="off">"No microphone"</option>
                </select>
            </div>
            <div class="touchups" class:off=move || !cam_on()>
                <div class="field-label">"Camera touch-ups"</div>
                <label class="touch-row">
                    <span class="touch-icon"><Icon name="aperture" size=18/></span>
                    <span class="switch-text">
                        <span class="rc-title">"Blur my background"</span>
                        <span class="rc-desc">"Hides what's behind you"</span>
                    </span>
                    <input
                        type="checkbox"
                        class="switch"
                        aria-label="Blur my background"
                        prop:checked=blur
                        on:change=move |ev| set_touchup("blur", event_target_checked(&ev))
                    />
                </label>
                <label class="touch-row">
                    <span class="touch-icon"><Icon name="sun" size=18/></span>
                    <span class="switch-text">
                        <span class="rc-title">"Fix my lighting"</span>
                        <span class="rc-desc">"Brightens a dark or uneven face"</span>
                    </span>
                    <input
                        type="checkbox"
                        class="switch"
                        aria-label="Fix my lighting"
                        prop:checked=light
                        on:change=move |ev| set_touchup("light", event_target_checked(&ev))
                    />
                </label>
                {move || st.read().touch_note.clone().map(|n| view! { <p class="touch-note" role="status">{n}</p> })}
                <Show when=move || !cam_on()>
                    <p class="touch-note">"These apply to your camera. Turn it on to see them."</p>
                </Show>
            </div>
            <p class="auto-note">
                <Icon name="check" size=15/>
                <span>"Sharp video and clear sound are automatic: up to 1440p, and background noise is cleaned up after you stop."</span>
            </p>
            <button class="btn primary record-btn" on:click=start>
                <span class="rec-glyph light"></span>
                "Start recording"
            </button>
            <p class="rec-tip">
                <Icon name="info" size=14/>
                <span>"When Chrome asks what to share, pick " <strong>"Entire screen"</strong> " so your camera bubble is in the video."</span>
            </p>
        }
    };

    // While recording: the controls in the extension's small window, or what happens next on
    // the full page (the timer and controls are on the stage there).
    let live = move || {
        if popup {
            view! { <LiveCard st/> }.into_any()
        } else {
            view! {
                <div class="after-stop">
                    <span class="after-icon"><Icon name="scissors" size=18/></span>
                    <div>
                        <b>"After you stop"</b>
                        <p>"You can trim it before sending. The link is ready either way and stays the same after edits. The summary and chapters appear a minute later."</p>
                    </div>
                </div>
            }
            .into_any()
        }
    };

    // Space pauses and Esc stops, while this page has focus.
    Effect::new(move |_| {
        let handle = window_event_listener(leptos::ev::keydown, move |ev| {
            let p = phase.get_untracked();
            if !is_live(&p) || super::shell::typing_in_field() {
                return;
            }
            match ev.key().as_str() {
                " " => {
                    ev.prevent_default();
                    if p == "paused" { recorder::resume_recording() } else { recorder::pause_recording() }
                }
                "Escape" => {
                    ev.prevent_default();
                    spawn_local(async move {
                        let _ = recorder::stop_recording().await;
                    });
                }
                _ => {}
            }
        });
        on_cleanup(move || handle.remove());
    });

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
        <div class="rec-panel" class:popup=popup aria-label="Recording settings">
            {popup.then(|| view! {
                <div class="rec-head">
                    <Logo/>
                    <span class="rec-head-sub">"New recording"</span>
                </div>
            })}
            {move || st.read().message.clone().map(|m| view! {
                <div class="notice"><Icon name="info" size=15/><span>{m}</span></div>
            })}
            {body}
        </div>
    }
}
