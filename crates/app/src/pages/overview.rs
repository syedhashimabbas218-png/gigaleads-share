//! AI overview side panel: summary, chapters, action items, transcript.

use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::err_text;
use crate::{
    api::{AiOverview, TranscriptLine},
    recorder,
    ui::{copy_with_toast, use_toasts, Icon},
};

/// Current playback position (seconds), shared by the player and the transcript.
#[derive(Clone, Copy)]
pub struct PlayerClock(pub RwSignal<f64>);

pub type OverviewResource = Resource<Result<AiOverview, ServerFnError>>;

fn stamp(ms: i64) -> String {
    let t = ms / 1000;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// Jump the page's player to `ms` and play.
pub fn seek(ms: i64) {
    if let Ok(Some(el)) = document().query_selector("video.player") {
        let video: web_sys::HtmlMediaElement = el.unchecked_into();
        video.set_current_time(ms as f64 / 1000.0);
        let _ = video.play();
    }
}

fn srt_time(ms: i64) -> String {
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

/// Plain text with timestamps.
pub fn transcript_txt(lines: &[TranscriptLine]) -> String {
    lines.iter().map(|l| format!("[{}] {}", stamp(l.start_ms), l.text)).collect::<Vec<_>>().join("\n") + "\n"
}

/// SubRip subtitles (works in most video editors and players).
pub fn transcript_srt(lines: &[TranscriptLine]) -> String {
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        let end = if l.end_ms > l.start_ms { l.end_ms } else { lines.get(i + 1).map_or(l.start_ms + 3000, |n| n.start_ms) };
        out.push_str(&format!("{}\n{} --> {}\n{}\n\n", i + 1, srt_time(l.start_ms), srt_time(end), l.text));
    }
    out
}

/// "Q4 roadmap: walkthrough!" -> "q4-roadmap-walkthrough"
pub fn file_slug(title: &str) -> String {
    let s: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let s: String = s.chars().take(60).collect();
    if s.is_empty() { "transcript".into() } else { s }
}

/// Polls while the overview is being generated.
pub fn poll_overview(ov: OverviewResource) {
    Effect::new(move |_| {
        if let Some(Ok(o)) = ov.get() {
            if o.in_progress() {
                super::after(Duration::from_millis(2500), move || ov.refetch());
            }
        }
    });
}

#[component]
fn Working(label: &'static str) -> impl IntoView {
    view! {
        <div class="ai-working">
            <div class="ai-badge"><Icon name="sparkles" size=14/>{label}</div>
            <div class="line shimmer"></div>
            <div class="line shimmer"></div>
            <div class="line short shimmer"></div>
        </div>
    }
}

#[component]
fn Note(icon: &'static str, #[prop(into)] text: String, #[prop(default = None)] action: Option<(&'static str, Callback<()>)>) -> impl IntoView {
    view! {
        <div class="ai-note">
            <span class="ai-note-icon"><Icon name=icon size=18/></span>
            <p>{text}</p>
            {action.map(|(label, cb)| view! {
                <button class="btn small" on:click=move |_| cb.run(())>
                    <Icon name="sparkles" size=14/>
                    {label}
                </button>
            })}
        </div>
    }
}

#[component]
pub fn OverviewTab(
    ov: OverviewResource,
    #[prop(default = None)] on_regenerate: Option<Callback<()>>,
    #[prop(default = None)] on_use_title: Option<Callback<String>>,
    #[prop(default = None)] current_title: Option<RwSignal<String>>,
) -> impl IntoView {
    view! {
        <Transition fallback=|| view! { <Working label="Loading…"/> }>
            {move || Suspend::new(async move {
                match ov.await {
                    Err(e) => view! { <Note icon="alert" text=err_text(e)/> }.into_any(),
                    Ok(o) => match o.status.as_str() {
                        "pending" | "transcribing" => view! { <Working label="Transcribing your video…"/> }.into_any(),
                        "summarizing" => view! { <Working label="Writing the summary…"/> }.into_any(),
                        "unavailable" => view! {
                            <Note icon="info" text=o.message.unwrap_or_else(|| "No AI overview for this video.".into())/>
                        }
                        .into_any(),
                        "failed" => view! {
                            <Note
                                icon="alert"
                                text=o.message.unwrap_or_else(|| "The AI overview couldn't be created.".into())
                                action=on_regenerate.map(|cb| ("Try again", cb))
                            />
                        }
                        .into_any(),
                        "ready" => view! { <Ready o on_regenerate on_use_title current_title/> }.into_any(),
                        _ => view! {
                            <Note
                                icon="sparkles"
                                text="No AI overview for this video yet."
                                action=on_regenerate.map(|cb| ("Generate", cb))
                            />
                        }
                        .into_any(),
                    },
                }
            })}
        </Transition>
    }
}

#[component]
fn Ready(
    o: AiOverview,
    on_regenerate: Option<Callback<()>>,
    on_use_title: Option<Callback<String>>,
    current_title: Option<RwSignal<String>>,
) -> impl IntoView {
    let suggestion = StoredValue::new(o.suggested_title.clone());
    let show_suggestion = move || match (suggestion.get_value(), current_title) {
        (Some(s), Some(t)) => on_use_title.is_some() && t.get().trim() != s.trim(),
        _ => false,
    };
    view! {
        <div class="ai">
            <div class="ai-head">
                <span class="ai-badge"><Icon name="sparkles" size=14/>"AI overview"</span>
                {on_regenerate.map(|cb| view! {
                    <button class="icon-btn sm" title="Regenerate" aria-label="Regenerate overview" on:click=move |_| cb.run(())>
                        <Icon name="refresh" size=15/>
                    </button>
                })}
            </div>
            {o.summary.clone().map(|s| view! { <p class="ai-summary">{s}</p> })}
            {o.message.clone().map(|m| view! { <p class="hint"><Icon name="info" size=14/>{m}</p> })}
            {(!o.chapters.is_empty()).then(|| view! {
                <div class="ai-section">
                    <h4>"Chapters"</h4>
                    <ol class="chapters">
                        {o.chapters.iter().map(|c| {
                            let at = c.start_ms;
                            view! {
                                <li>
                                    <button class="chapter" on:click=move |_| seek(at)>
                                        <span class="ts">{stamp(at)}</span>
                                        <span class="chapter-title">{c.title.clone()}</span>
                                    </button>
                                </li>
                            }
                        }).collect_view()}
                    </ol>
                </div>
            })}
            {(!o.action_items.is_empty()).then(|| view! {
                <div class="ai-section">
                    <h4>"Action items"</h4>
                    <ul class="actions">
                        {o.action_items.iter().map(|a| view! {
                            <li><Icon name="check-square" size=16/><span>{a.clone()}</span></li>
                        }).collect_view()}
                    </ul>
                </div>
            })}
            <Show when=show_suggestion>
                <div class="ai-suggest">
                    <span class="field-label">"Suggested title"</span>
                    <div class="sug-row">
                        <span class="sug-title">{suggestion.get_value()}</span>
                        <button
                            class="btn small"
                            on:click=move |_| {
                                if let (Some(cb), Some(t)) = (on_use_title, suggestion.get_value()) {
                                    cb.run(t);
                                }
                            }
                        >
                            "Use"
                        </button>
                    </div>
                </div>
            </Show>
            <p class="ai-foot">"Written by AI from the transcript. Double-check important details."</p>
        </div>
    }
}

#[component]
pub fn TranscriptTab(ov: OverviewResource, #[prop(into, default = "transcript".to_string())] file_stem: String) -> impl IntoView {
    let toasts = use_toasts();
    let clock = use_context::<PlayerClock>();
    let stem = StoredValue::new(file_slug(&file_stem));
    view! {
        <Transition fallback=|| view! { <Working label="Loading…"/> }>
            {move || Suspend::new(async move {
                match ov.await {
                    Ok(o) if !o.transcript.is_empty() => {
                        let full = StoredValue::new(transcript_txt(&o.transcript));
                        let srt = StoredValue::new(transcript_srt(&o.transcript));
                        let starts: Vec<i64> = o.transcript.iter().map(|l| l.start_ms).collect();
                        view! {
                            <div class="tx-head">
                                <span class="muted">{format!("{} lines", o.transcript.len())}</span>
                                <div class="tx-actions">
                                    <button class="btn small" on:click=move |_| copy_with_toast(full.get_value(), toasts, "Transcript copied")>
                                        <Icon name="copy" size=14/>
                                        "Copy"
                                    </button>
                                    <button
                                        class="btn small"
                                        title="Download as text"
                                        on:click=move |_| recorder::download_text(&format!("{}.txt", stem.get_value()), &full.get_value(), "text/plain;charset=utf-8")
                                    >
                                        <Icon name="download" size=14/>
                                        ".txt"
                                    </button>
                                    <button
                                        class="btn small"
                                        title="Download as subtitles"
                                        on:click=move |_| recorder::download_text(&format!("{}.srt", stem.get_value()), &srt.get_value(), "application/x-subrip;charset=utf-8")
                                    >
                                        <Icon name="download" size=14/>
                                        ".srt"
                                    </button>
                                </div>
                            </div>
                            <ol class="transcript">
                                {o.transcript.iter().enumerate().map(|(i, l)| {
                                    let at = l.start_ms;
                                    let until = starts.get(i + 1).copied().unwrap_or(i64::MAX);
                                    let active = move || clock.is_some_and(|c| {
                                        let ms = (c.0.get() * 1000.0) as i64;
                                        ms >= at && ms < until && c.0.get() > 0.0
                                    });
                                    view! {
                                        <li>
                                            <button class="tx-line" class:active=active on:click=move |_| seek(at)>
                                                <span class="ts">{stamp(at)}</span>
                                                <span class="tx-text">{l.text.clone()}</span>
                                            </button>
                                        </li>
                                    }
                                }).collect_view()}
                            </ol>
                        }
                        .into_any()
                    }
                    Ok(o) if o.in_progress() => view! { <Working label="Transcribing your video…"/> }.into_any(),
                    Ok(_) => view! { <Note icon="text" text="No transcript for this video."/> }.into_any(),
                    Err(e) => view! { <Note icon="alert" text=err_text(e)/> }.into_any(),
                }
            })}
        </Transition>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: i64, e: i64, t: &str) -> TranscriptLine {
        TranscriptLine { start_ms: s, end_ms: e, text: t.into() }
    }

    #[test]
    fn exports() {
        let lines = vec![line(0, 2400, "Hi team."), line(62_500, 62_500, "Bye.")];
        assert_eq!(transcript_txt(&lines), "[0:00] Hi team.\n[1:02] Bye.\n");
        assert_eq!(transcript_srt(&lines), "1\n00:00:00,000 --> 00:00:02,400\nHi team.\n\n2\n00:01:02,500 --> 00:01:05,500\nBye.\n\n");
        assert_eq!(file_slug("Q4 roadmap: walk-through!"), "q4-roadmap-walk-through");
        assert_eq!(file_slug("!!!"), "transcript");
    }
}
