//! The editor: trim the ends, split and remove parts, and drop long pauses before sharing.
//! Nothing is cut from the original recording. The page saves a list of removed parts and the
//! server makes the edited video from it, under the same link.

use std::time::Duration;

use leptos::{html, prelude::*, task::spawn_local};
use leptos_meta::Title;
use leptos_router::hooks::{use_navigate, use_params_map};

use super::{err_text, shell::{typing_in_field, AppShell}};
use crate::{
    api::{get_editor, save_edits, EditorData, TranscriptLine},
    recorder,
    ui::{use_toasts, Icon},
};

/// Parts shorter than this can't be made by splitting.
const MIN_PART_MS: i64 = 300;
/// The edited video keeps at least this much.
const MIN_KEEP_MS: i64 = 1000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// Removed from the start (trim handle).
    Start,
    /// Removed from the end (trim handle).
    End,
    /// A part the person removed.
    Cut,
    /// A long pause found from the transcript.
    Pause,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Edit {
    kind: Kind,
    start: i64,
    end: i64,
}

/// Everything undo and redo go through.
#[derive(Clone, PartialEq, Debug, Default)]
struct Plan {
    edits: Vec<Edit>,
    splits: Vec<i64>,
}

impl Plan {
    fn from_saved(cuts: &[(i64, i64)], pauses: &[(i64, i64)], duration: i64) -> Self {
        let near = |a: i64, b: i64| (a - b).abs() <= 60;
        let edits = cuts
            .iter()
            .map(|&(start, end)| {
                let kind = if start <= 0 {
                    Kind::Start
                } else if end >= duration {
                    Kind::End
                } else if pauses.iter().any(|&(ps, pe)| near(ps, start) && near(pe, end)) {
                    Kind::Pause
                } else {
                    Kind::Cut
                };
                Edit { kind, start, end }
            })
            .collect();
        Plan { edits, splits: vec![] }
    }

    /// Removed ranges, sorted and merged.
    fn cuts(&self) -> Vec<(i64, i64)> {
        let mut ranges: Vec<(i64, i64)> = self.edits.iter().filter(|e| e.end > e.start).map(|e| (e.start, e.end)).collect();
        ranges.sort();
        let mut out: Vec<(i64, i64)> = Vec::with_capacity(ranges.len());
        for (s, e) in ranges {
            match out.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => out.push((s, e)),
            }
        }
        out
    }

    fn trim_start(&self) -> i64 {
        self.edits.iter().find(|e| e.kind == Kind::Start).map_or(0, |e| e.end)
    }

    fn trim_end(&self, duration: i64) -> i64 {
        self.edits.iter().find(|e| e.kind == Kind::End).map_or(duration, |e| e.start)
    }

    fn has_pauses(&self) -> bool {
        self.edits.iter().any(|e| e.kind == Kind::Pause)
    }

    /// Kept stretches between cuts and splits.
    fn parts(&self, duration: i64) -> Vec<(i64, i64)> {
        let cuts = self.cuts();
        let mut marks = vec![0, duration];
        marks.extend(self.splits.iter().copied());
        for &(s, e) in &cuts {
            marks.push(s);
            marks.push(e);
        }
        marks.retain(|&m| (0..=duration).contains(&m));
        marks.sort_unstable();
        marks.dedup();
        marks
            .windows(2)
            .map(|w| (w[0], w[1]))
            .filter(|&(a, b)| b > a && cut_at(&cuts, (a + b) / 2).is_none())
            .collect()
    }

    fn set_trim(&mut self, kind: Kind, at: i64, duration: i64) {
        self.edits.retain(|e| e.kind != kind);
        match kind {
            Kind::Start if at > 0 => self.edits.push(Edit { kind, start: 0, end: at }),
            Kind::End if at < duration => self.edits.push(Edit { kind, start: at, end: duration }),
            _ => {}
        }
    }
}

fn cut_at(cuts: &[(i64, i64)], t: i64) -> Option<(i64, i64)> {
    cuts.iter().copied().find(|&(s, e)| t >= s && t < e)
}

fn removed(cuts: &[(i64, i64)]) -> i64 {
    cuts.iter().map(|(s, e)| e - s).sum()
}

/// Time in the edited video for a time in the recording.
fn to_edited(cuts: &[(i64, i64)], t: i64) -> i64 {
    let mut out = t;
    for &(s, e) in cuts {
        if t >= e {
            out -= e - s;
        } else if t > s {
            out -= t - s;
        }
    }
    out.max(0)
}

fn clock(ms: i64) -> String {
    let t = ms.max(0) / 1000;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn seconds_text(ms: i64) -> String {
    let s = (ms + 500) / 1000;
    if s == 1 {
        "1 second".into()
    } else if s < 90 {
        format!("{s} seconds")
    } else {
        format!("{} min {} s", s / 60, s % 60)
    }
}

/// What was said in a removed part, for the list of edits.
fn said_in(lines: &[TranscriptLine], start: i64, end: i64) -> Option<String> {
    let line = lines.iter().find(|l| {
        let mid = (l.start_ms + l.end_ms) / 2;
        mid >= start && mid < end
    })?;
    let text = line.text.trim();
    if text.is_empty() {
        return None;
    }
    let mut short: String = text.chars().take(32).collect();
    if text.chars().count() > 32 {
        short = format!("{}…", short.trim_end());
    }
    Some(short)
}

/// Spacing of the time labels on the ruler.
fn tick_step(duration: i64, zoom: f64) -> i64 {
    let target = 7.0 * zoom;
    [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1200, 1800, 3600]
        .into_iter()
        .map(|s| s * 1000)
        .find(|step| duration as f64 / *step as f64 <= target)
        .unwrap_or(3_600_000)
}

#[component]
pub fn EditPage() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let data = Resource::new(move || id.get(), get_editor);
    view! {
        <AppShell>
            <Title text="Edit video"/>
            <Transition fallback=|| view! { <div class="ed-loading"><div class="pframe placeholder shimmer"></div></div> }>
                {move || Suspend::new(async move {
                    match data.await {
                        Ok(d) => view! { <Editor d/> }.into_any(),
                        Err(e) => view! {
                            <div class="empty">
                                <div class="empty-icon"><Icon name="scissors" size=24/></div>
                                <h2>"This video can't be edited right now"</h2>
                                <p>{err_text(e)}</p>
                                <a class="btn" href=format!("/v/{}", id.get_untracked())>"Back to video"</a>
                            </div>
                        }
                        .into_any(),
                    }
                })}
            </Transition>
        </AppShell>
    }
}

#[component]
fn Editor(d: EditorData) -> impl IntoView {
    let toasts = use_toasts();
    let navigate = use_navigate();
    let duration = d.duration_ms.max(1);
    let id = StoredValue::new(d.id.clone());
    let link = StoredValue::new(d.public_url.clone().unwrap_or_else(|| d.team_url.clone()));
    let lines = StoredValue::new(d.transcript.clone());
    let pauses = StoredValue::new(d.pauses.clone());
    let peaks = d.peaks.clone();

    let first = Plan::from_saved(&d.cuts, &d.pauses, duration);
    let plan = RwSignal::new(first.clone());
    let undo_stack = RwSignal::new(Vec::<Plan>::new());
    let redo_stack = RwSignal::new(Vec::<Plan>::new());
    let selected = RwSignal::new(None::<(i64, i64)>);
    let title = RwSignal::new(d.title.clone());
    let clean = RwSignal::new(d.clean_sound);
    let saving = RwSignal::new(false);
    let zoom = RwSignal::new(1.0_f64);
    let now = RwSignal::new(0_i64);
    let playing = RwSignal::new(false);
    let first_title = d.title.clone();
    let first_clean = d.clean_sound;
    let first_plan = StoredValue::new(first);

    let cuts = Memo::new(move |_| plan.with(Plan::cuts));
    let kept = Memo::new(move |_| duration - removed(&cuts.get()));
    let dirty = Memo::new(move |_| {
        plan.with(|p| p.cuts() != first_plan.with_value(Plan::cuts)) || clean.get() != first_clean || title.get().trim() != first_title
    });

    // Every change goes through here so it can be undone.
    let change = move |f: &dyn Fn(&mut Plan)| {
        let before = plan.get_untracked();
        let mut after = before.clone();
        f(&mut after);
        if after != before {
            undo_stack.update(|u| u.push(before));
            redo_stack.update(Vec::clear);
            plan.set(after);
            selected.set(None);
        }
    };
    let undo = move || {
        if let Some(prev) = undo_stack.try_update(Vec::pop).flatten() {
            redo_stack.update(|r| r.push(plan.get_untracked()));
            plan.set(prev);
            selected.set(None);
        }
    };
    let redo = move || {
        if let Some(next) = redo_stack.try_update(Vec::pop).flatten() {
            undo_stack.update(|u| u.push(plan.get_untracked()));
            plan.set(next);
            selected.set(None);
        }
    };

    // ---- preview ----
    let video_ref = NodeRef::<html::Video>::new();
    let seek = move |t: i64| {
        let t = t.clamp(0, duration);
        now.set(t);
        if let Some(v) = video_ref.get_untracked() {
            v.set_current_time(t as f64 / 1000.0);
        }
    };
    // Skips removed parts while the preview plays.
    let skip_cuts = move || {
        // The preview can fire after the editor has closed.
        if playing.is_disposed() {
            return;
        }
        let Some(v) = video_ref.get_untracked() else { return };
        let t = (v.current_time() * 1000.0) as i64;
        let cs = cuts.get_untracked();
        if let Some((_, end)) = cut_at(&cs, t) {
            if end >= duration {
                let _ = v.pause();
                let last = cs.iter().rev().find(|c| c.1 >= duration).map_or(duration, |c| c.0);
                v.set_current_time((last as f64 - 50.0).max(0.0) / 1000.0);
            } else {
                v.set_current_time(end as f64 / 1000.0);
            }
        }
        now.set((v.current_time() * 1000.0) as i64);
    };
    Effect::new(move |_| {
        if playing.get() {
            let handle = set_interval_with_handle(skip_cuts, Duration::from_millis(40)).ok();
            on_cleanup(move || {
                if let Some(h) = handle {
                    h.clear();
                }
            });
        }
    });
    let toggle_play = move || {
        let Some(v) = video_ref.get_untracked() else { return };
        if v.paused() {
            let t = (v.current_time() * 1000.0) as i64;
            let start = plan.with_untracked(Plan::trim_start);
            let end = plan.with_untracked(|p| p.trim_end(duration));
            if t >= end - 100 || t < start {
                v.set_current_time(start as f64 / 1000.0);
            }
            skip_cuts();
            let _ = v.play();
        } else {
            let _ = v.pause();
        }
    };

    // ---- editing actions ----
    let split = move || {
        let t = now.get_untracked();
        let cs = cuts.get_untracked();
        let parts = plan.with_untracked(|p| p.parts(duration));
        let fits = cut_at(&cs, t).is_none() && parts.iter().any(|&(a, b)| t - a >= MIN_PART_MS && b - t >= MIN_PART_MS);
        if fits {
            change(&|p: &mut Plan| p.splits.push(t));
            // Select the part after the split, ready to remove.
            if let Some(part) = plan.with_untracked(|p| p.parts(duration)).into_iter().find(|&(a, _)| a == t) {
                selected.set(Some(part));
            }
        } else {
            toasts.show("Move the playhead to where you want to split");
        }
    };
    let remove_selected = move || {
        let Some((a, b)) = selected.get_untracked() else {
            toasts.show("Click a part of the timeline first");
            return;
        };
        if kept.get_untracked() - (b - a) < MIN_KEEP_MS {
            toasts.show("Keep at least a second of video");
            return;
        }
        let kind = if a <= 0 {
            Kind::Start
        } else if b >= duration {
            Kind::End
        } else {
            Kind::Cut
        };
        change(&|p: &mut Plan| {
            match kind {
                Kind::Start => {
                    let to = b.max(p.trim_start());
                    p.set_trim(Kind::Start, to, duration);
                }
                Kind::End => {
                    let from = a.min(p.trim_end(duration));
                    p.set_trim(Kind::End, from, duration);
                }
                _ => p.edits.push(Edit { kind: Kind::Cut, start: a, end: b }),
            }
            p.splits.retain(|&s| s <= a || s >= b);
        });
    };
    let toggle_pauses = move || {
        if plan.with_untracked(Plan::has_pauses) {
            change(&|p: &mut Plan| p.edits.retain(|e| e.kind != Kind::Pause));
        } else {
            let found = pauses.get_value();
            let extra: i64 = found.iter().map(|(s, e)| e - s).sum();
            if kept.get_untracked() - extra < MIN_KEEP_MS {
                toasts.show("Keep at least a second of video");
                return;
            }
            change(&|p: &mut Plan| p.edits.extend(found.iter().map(|&(start, end)| Edit { kind: Kind::Pause, start, end })));
        }
    };
    let restore = move |edit: Edit| change(&|p: &mut Plan| p.edits.retain(|e| *e != edit));

    // Keyboard: Space plays, S splits, Backspace removes, Ctrl+Z / Ctrl+Shift+Z undo and redo.
    Effect::new(move |_| {
        let handle = window_event_listener(leptos::ev::keydown, move |ev| {
            if typing_in_field() {
                return;
            }
            let ctrl = ev.ctrl_key() || ev.meta_key();
            let key = ev.key();
            match key.as_str() {
                "z" | "Z" if ctrl => {
                    ev.prevent_default();
                    if ev.shift_key() { redo() } else { undo() }
                }
                "y" if ctrl => {
                    ev.prevent_default();
                    redo();
                }
                " " | "k" if !ctrl => {
                    ev.prevent_default();
                    toggle_play();
                }
                "s" | "S" if !ctrl && !ev.alt_key() => {
                    ev.prevent_default();
                    split();
                }
                "Backspace" | "Delete" => {
                    ev.prevent_default();
                    remove_selected();
                }
                "ArrowLeft" | "ArrowRight" if !ctrl => {
                    ev.prevent_default();
                    let step = if ev.shift_key() { 5000 } else { 1000 };
                    seek(now.get_untracked() + if key == "ArrowLeft" { -step } else { step });
                }
                _ => {}
            }
        });
        on_cleanup(move || handle.remove());
    });

    // ---- timeline ----
    let canvas_ref = NodeRef::<html::Div>::new();
    let strip_ref = NodeRef::<html::Div>::new();
    let time_at = move |client_x: i32| -> i64 {
        let Some(el) = canvas_ref.get_untracked() else { return 0 };
        let rect = el.get_bounding_client_rect();
        let x = (client_x as f64 - rect.left()) / rect.width().max(1.0);
        (x.clamp(0.0, 1.0) * duration as f64).round() as i64
    };
    let pct = move |t: i64| format!("{:.4}%", t as f64 * 100.0 / duration as f64);
    let width_pct = move |a: i64, b: i64| format!("{:.4}%", (b - a).max(0) as f64 * 100.0 / duration as f64);

    // Trim handles: one undo step per drag.
    let dragging = RwSignal::new(None::<Kind>);
    let start_drag = move |kind: Kind, ev: leptos::ev::PointerEvent| {
        ev.prevent_default();
        ev.stop_propagation();
        if let Some(target) = ev.current_target() {
            let el: web_sys::Element = wasm_bindgen::JsCast::unchecked_into(target);
            let _ = el.set_pointer_capture(ev.pointer_id());
        }
        undo_stack.update(|u| u.push(plan.get_untracked()));
        redo_stack.update(Vec::clear);
        selected.set(None);
        dragging.set(Some(kind));
    };
    let move_drag = move |ev: leptos::ev::PointerEvent| {
        let Some(kind) = dragging.get_untracked() else { return };
        let t = time_at(ev.client_x());
        plan.update(|p| match kind {
            Kind::Start => {
                let limit = p.trim_end(duration) - MIN_KEEP_MS;
                p.set_trim(Kind::Start, t.min(limit).max(0), duration);
            }
            _ => {
                let limit = p.trim_start() + MIN_KEEP_MS;
                p.set_trim(Kind::End, t.max(limit).min(duration), duration);
            }
        });
        let at = match kind {
            Kind::Start => plan.with_untracked(Plan::trim_start),
            _ => plan.with_untracked(|p| p.trim_end(duration)),
        };
        seek(at);
    };
    let end_drag = move |_ev: leptos::ev::PointerEvent| {
        if dragging.get_untracked().is_some() {
            dragging.set(None);
            // A drag that changed nothing is not an undo step.
            if undo_stack.with_untracked(|u| u.last() == Some(&plan.get_untracked())) {
                undo_stack.update(|u| {
                    u.pop();
                });
            }
        }
    };

    let ticks = move || {
        let step = tick_step(duration, zoom.get());
        (0..=duration / step).map(move |i| i * step).filter(move |t| *t < duration || *t == 0).collect::<Vec<_>>()
    };
    let bars = move || {
        let n = ((200.0 * zoom.get()) as usize).min(1200).min(peaks.len().max(1));
        if peaks.is_empty() {
            return vec![];
        }
        (0..n)
            .map(|i| {
                let a = i * peaks.len() / n;
                let b = ((i + 1) * peaks.len() / n).max(a + 1).min(peaks.len());
                let level = peaks[a..b].iter().copied().max().unwrap_or(0);
                6 + (level as u32 * 94 / 255)
            })
            .collect::<Vec<_>>()
    };
    let has_wave = !d.peaks.is_empty();

    // Film strip from the recording, drawn in the browser.
    let mounted = RwSignal::new(false);
    let source = d.source_url.clone();
    Effect::new(move |_| {
        mounted.set(true);
        if let (Some(strip), Some(src)) = (strip_ref.get(), source.clone()) {
            film_strip(strip.into(), src, duration, 14);
        }
    });

    // ---- the list of edits ----
    struct Row {
        edit: Option<Edit>,
        title: String,
        detail: String,
        mono: bool,
    }
    let rows = move || {
        let p = plan.get();
        let mut edits = p.edits.clone();
        edits.sort_by_key(|e| e.start);
        let mut rows = vec![];
        for e in edits.iter().filter(|e| e.kind != Kind::Pause) {
            let title = match e.kind {
                Kind::Start => "Trimmed the start".to_string(),
                Kind::End => "Trimmed the end".to_string(),
                _ => lines.with_value(|l| said_in(l, e.start, e.end)).map_or_else(|| "Removed a part".into(), |s| format!("Cut “{s}”")),
            };
            rows.push(Row { edit: Some(*e), title, detail: format!("{} – {}", clock(e.start), clock(e.end)), mono: true });
        }
        let pause_count = edits.iter().filter(|e| e.kind == Kind::Pause).count();
        if pause_count > 0 {
            let total: i64 = edits.iter().filter(|e| e.kind == Kind::Pause).map(|e| e.end - e.start).sum();
            rows.push(Row {
                edit: None,
                title: if pause_count == 1 { "Removed 1 pause".into() } else { format!("Removed {pause_count} pauses") },
                detail: seconds_text(total),
                mono: false,
            });
        }
        rows
    };

    let pause_total: i64 = d.pauses.iter().map(|(s, e)| e - s).sum();
    let pause_count = d.pauses.len();
    let clean_state = d.clean_state.clone();
    let clean_disabled = matches!(clean_state.as_str(), "none" | "failed");
    let clean_note = move || {
        let note = match (clean_state.as_str(), clean.get()) {
            ("none", _) => "This video has no sound",
            ("failed", _) => "The sound couldn't be cleaned up for this video",
            (_, false) => "Playing your original sound",
            ("pending", true) => "Getting the clean sound ready. It's used as soon as it's done.",
            _ => "Background noise removed, volume evened out",
        };
        if clean.get() != first_clean { format!("{note}. Applies when you save.") } else { note.to_string() }
    };

    // ---- save ----
    let back_href = format!("/v/{}", d.id);
    let save = {
        let navigate = navigate.clone();
        move |_| {
            if saving.get_untracked() {
                return;
            }
            saving.set(true);
            let ranges = cuts.get_untracked();
            let json = format!("[{}]", ranges.iter().map(|(a, b)| format!("[{a},{b}]")).collect::<Vec<_>>().join(","));
            let (vid, name, keep_clean, url) = (id.get_value(), title.get_untracked(), clean.get_untracked(), link.get_value());
            let navigate = navigate.clone();
            spawn_local(async move {
                match save_edits(vid.clone(), name, json, keep_clean).await {
                    Ok(()) => {
                        let copied = matches!(recorder::copy_text(url).await, Ok(v) if v.as_bool() == Some(true));
                        toasts.show(if copied { "Saved. Link copied" } else { "Saved" });
                        navigate(&format!("/v/{vid}"), Default::default());
                    }
                    Err(e) => {
                        saving.set(false);
                        toasts.show(err_text(e));
                    }
                }
            });
        }
    };
    let leave = move |ev: leptos::ev::MouseEvent| {
        if dirty.get_untracked() && !saving.get_untracked() {
            let ok = window().confirm_with_message("Leave without saving your edits?").unwrap_or(true);
            if !ok {
                ev.prevent_default();
            }
        }
    };

    view! {
        <div class="editor">
            <div class="ed-top">
                <a class="btn" href=back_href on:click=leave>
                    <Icon name="chevron-left" size=18/>
                    "Back to video"
                </a>
                <div class="ed-name">
                    <span class="eyebrow">"Editing"</span>
                    <input
                        class="ed-title"
                        aria-label="Video title"
                        maxlength="200"
                        prop:value=move || title.get()
                        on:input=move |ev| title.set(event_target_value(&ev))
                    />
                </div>
                <div class="ed-actions">
                    <button class="icon-btn bordered" aria-label="Undo" title="Undo (Ctrl+Z)" disabled=move || undo_stack.with(Vec::is_empty) on:click=move |_| undo()>
                        <Icon name="undo" size=18/>
                    </button>
                    <button class="icon-btn bordered" aria-label="Redo" title="Redo (Ctrl+Shift+Z)" disabled=move || redo_stack.with(Vec::is_empty) on:click=move |_| redo()>
                        <Icon name="redo" size=18/>
                    </button>
                    <button class="btn primary" disabled=move || saving.get() on:click=save>
                        {move || if saving.get() {
                            view! { <span class="spinner sm"></span>"Saving…" }.into_any()
                        } else {
                            view! { <Icon name="link" size=18/>"Save and copy link" }.into_any()
                        }}
                    </button>
                </div>
            </div>

            {d.saving.then(|| view! {
                <div class="edit-banner" role="status">
                    <div class="spinner"></div>
                    <span>"Your last edits are still being saved. You can keep editing."</span>
                </div>
            })}

            <div class="ed-layout">
                <section class="ed-main" aria-label="Preview">
                    <div class="ed-preview">
                        {match d.source_url.clone() {
                            Some(src) => view! {
                                <video
                                    node_ref=video_ref
                                    src=src
                                    poster=d.poster_url.clone().unwrap_or_default()
                                    preload="auto"
                                    playsinline=true
                                    on:play=move |_| { playing.try_set(true); }
                                    on:pause=move |_| { playing.try_set(false); }
                                    on:ended=move |_| { playing.try_set(false); }
                                    on:timeupdate=move |_| skip_cuts()
                                    on:seeked=move |_| skip_cuts()
                                    on:click=move |_| toggle_play()
                                ></video>
                            }.into_any(),
                            None => view! { <div class="pframe placeholder"><span>"The recording isn't ready yet"</span></div> }.into_any(),
                        }}
                    </div>
                    <div class="ed-transport">
                        <button class="btn" aria-label=move || if playing.get() { "Pause" } else { "Play" } on:click=move |_| toggle_play()>
                            {move || if playing.get() {
                                view! { <Icon name="pause" size=18/>"Pause" }.into_any()
                            } else {
                                view! { <Icon name="play" size=18/>"Play" }.into_any()
                            }}
                        </button>
                        <span class="ed-time mono">
                            {move || clock(to_edited(&cuts.get(), now.get()))}
                            <span>" / " {move || clock(kept.get())}</span>
                        </span>
                        <Show when=move || { kept.get() < duration }>
                            <span class="ed-skip-note">{format!("· was {}", clock(duration))}</span>
                        </Show>
                        <span class="spacer"></span>
                        <span class="ed-skip-note hide-sm"><Icon name="scissors" size=14/>"The preview skips removed parts"</span>
                    </div>
                </section>

                <aside class="ed-side" aria-label="Edits">
                    <h2>"Edits"</h2>
                    {(pause_count > 0).then(|| view! {
                        <div class="ed-suggest">
                            <b>{if pause_count == 1 { "1 long pause found".to_string() } else { format!("{pause_count} long pauses found") }}</b>
                            <p>{format!("{} where nobody speaks, found from the transcript.", seconds_text(pause_total))}</p>
                            <button
                                class=move || if plan.with(Plan::has_pauses) { "btn" } else { "btn dark" }
                                on:click=move |_| toggle_pauses()
                            >
                                <Icon name="wand" size=16/>
                                {move || if plan.with(Plan::has_pauses) { "Put the pauses back" } else { "Remove the pauses" }}
                            </button>
                        </div>
                    })}
                    <label class="switch-row" class:disabled=clean_disabled>
                        <span class="switch-text">
                            <span class="rc-title">"Clean sound"</span>
                            <span class="rc-desc">{clean_note}</span>
                        </span>
                        <input
                            type="checkbox"
                            class="switch"
                            aria-label="Clean sound"
                            disabled=clean_disabled
                            prop:checked=move || clean.get() && !clean_disabled
                            on:change=move |ev| clean.set(event_target_checked(&ev))
                        />
                    </label>
                    <ul class="ed-list">
                        {move || {
                            let rows = rows();
                            if rows.is_empty() {
                                return view! {
                                    <li class="ed-empty">"No edits yet. Drag the orange handles to trim, or split and remove a part."</li>
                                }.into_any();
                            }
                            rows.into_iter().map(|r| {
                                let edit = r.edit;
                                view! {
                                    <li class="ed-item">
                                        <span class="ed-item-icon"><Icon name=if edit.is_some() { "scissors" } else { "pause-circle" } size=16/></span>
                                        <div class="ed-item-main">
                                            <div>{r.title}</div>
                                            <div class:mono=r.mono>{r.detail}</div>
                                        </div>
                                        <button class="link-btn" on:click=move |_| match edit {
                                            Some(e) => restore(e),
                                            None => toggle_pauses(),
                                        }>"Restore"</button>
                                    </li>
                                }
                            }).collect_view().into_any()
                        }}
                    </ul>
                    <p class="ed-note">
                        <Icon name="info" size=14/>
                        "Your original recording is kept. The link stays the same, and comments move with the edits."
                    </p>
                </aside>
            </div>

            <section class="timeline-panel" aria-label="Timeline">
                <div class="tl-toolbar" role="toolbar" aria-label="Edit tools">
                    <button class="btn" on:click=move |_| split()>
                        <Icon name="split" size=16/>
                        "Split here"
                        <span class="kbd">"S"</span>
                    </button>
                    <button class="btn" disabled=move || selected.get().is_none() on:click=move |_| remove_selected()>
                        <Icon name="scissors" size=16/>
                        "Remove selected part"
                        <span class="kbd">"⌫"</span>
                    </button>
                    <span class="spacer"></span>
                    <span class="tl-legend"><i></i>"Removed"</span>
                    <div class="tl-zoom" role="group" aria-label="Zoom">
                        <button class="icon-btn sm" aria-label="Zoom out" disabled=move || { zoom.get() <= 1.0 } on:click=move |_| zoom.update(|z| *z = (*z / 2.0).max(1.0))>
                            <Icon name="minus" size=16/>
                        </button>
                        <button class="icon-btn sm" aria-label="Zoom in" disabled=move || { zoom.get() >= 16.0 } on:click=move |_| zoom.update(|z| *z = (*z * 2.0).min(16.0))>
                            <Icon name="plus" size=16/>
                        </button>
                    </div>
                </div>
                <div class="tl-scroll">
                    <div
                        class="tl-canvas"
                        node_ref=canvas_ref
                        data-duration-ms=duration.to_string()
                        style:width=move || format!("{}%", zoom.get() * 100.0)
                        on:click=move |ev| seek(time_at(ev.client_x()))
                        on:pointermove=move_drag
                        on:pointerup=end_drag
                        on:pointercancel=end_drag
                    >
                        <div class="tl-ruler" aria-hidden="true">
                            <For each=ticks key=|t| *t let:t>
                                <span style:left=pct(t)>{clock(t)}</span>
                            </For>
                        </div>
                        <div class="tl-strip" node_ref=strip_ref aria-hidden="true"></div>
                        <div class="tl-wave" aria-hidden="true">
                            {move || if has_wave {
                                bars().into_iter().map(|h| view! { <i style:height=format!("{h}%")></i> }).collect_view().into_any()
                            } else {
                                view! { <span class="tl-wave-note">"The sound wave shows once the sound is cleaned up"</span> }.into_any()
                            }}
                        </div>
                        {move || plan.with(|p| p.parts(duration)).into_iter().map(|(a, b)| view! {
                            <button
                                class="tl-part"
                                class:selected=move || selected.get() == Some((a, b))
                                style:left=pct(a)
                                style:width=width_pct(a, b)
                                aria-label=format!("Part from {} to {}", clock(a), clock(b))
                                aria-pressed=move || (selected.get() == Some((a, b))).to_string()
                                on:click=move |_| selected.set(if selected.get_untracked() == Some((a, b)) { None } else { Some((a, b)) })
                            ></button>
                        }).collect_view()}
                        {move || {
                            let p = plan.get();
                            let cs = p.cuts();
                            let only_pauses = |a: i64, b: i64| p.edits.iter().filter(|e| e.start < b && e.end > a).all(|e| e.kind == Kind::Pause);
                            cs.into_iter().map(|(a, b)| {
                                let wide = (b - a) as f64 / duration as f64 * zoom.get_untracked() > 0.09;
                                let pause = only_pauses(a, b);
                                let inside: Vec<Edit> = p.edits.iter().copied().filter(|e| e.start < b && e.end > a).collect();
                                view! {
                                    <div class="tl-cut" class:pause=pause style:left=pct(a) style:width=width_pct(a, b) title=format!("Removed {} – {}", clock(a), clock(b))>
                                        {wide.then(|| {
                                            let inside = inside.clone();
                                            view! {
                                                <div class="tl-cut-chip">
                                                    <span>"Removed " <span class="mono">{clock(b - a)}</span></span>
                                                    <button on:click=move |ev| {
                                                        ev.stop_propagation();
                                                        let inside = inside.clone();
                                                        change(&move |p: &mut Plan| p.edits.retain(|e| !inside.contains(e)));
                                                    }>"Restore"</button>
                                                </div>
                                            }
                                        })}
                                    </div>
                                }
                            }).collect_view()
                        }}
                        {move || plan.with(|p| p.splits.clone()).into_iter().map(|s| view! { <span class="tl-split" style:left=pct(s)></span> }).collect_view()}
                        <button
                            class="tl-handle start"
                            style:left=move || pct(plan.with(Plan::trim_start))
                            aria-label=move || format!("Start of video, at {}. Drag to trim.", clock(plan.with(Plan::trim_start)))
                            on:pointerdown=move |ev| start_drag(Kind::Start, ev)
                            on:click=move |ev| ev.stop_propagation()
                        ></button>
                        <button
                            class="tl-handle end"
                            style:left=move || pct(plan.with(|p| p.trim_end(duration)))
                            aria-label=move || format!("End of video, at {}. Drag to trim.", clock(plan.with(|p| p.trim_end(duration))))
                            on:pointerdown=move |ev| start_drag(Kind::End, ev)
                            on:click=move |ev| ev.stop_propagation()
                        ></button>
                        <div class="tl-playhead" style:left=move || pct(now.get()) aria-hidden="true">
                            <span class="mono">{move || clock(now.get())}</span>
                        </div>
                    </div>
                </div>
                <p class="hint">
                    "Drag the orange handles to trim. Press " <span class="kbd">"S"</span>
                    " to split at the playhead, then remove the part you don't want."
                </p>
            </section>
        </div>
    }
}

/// Draws `count` frames of the recording into the strip, one after another, using a hidden
/// video element. Runs in the browser only.
fn film_strip(strip: web_sys::HtmlElement, src: String, duration_ms: i64, count: usize) {
    use std::{cell::Cell, rc::Rc};
    use wasm_bindgen::{closure::Closure, JsCast};

    if strip.child_element_count() > 0 || count == 0 {
        return;
    }
    let doc = document();
    let Ok(el) = doc.create_element("video") else { return };
    let video: web_sys::HtmlVideoElement = el.unchecked_into();
    video.set_muted(true);
    video.set_preload("auto");
    let _ = video.set_attribute("playsinline", "");
    let canvases: Vec<web_sys::HtmlCanvasElement> = (0..count)
        .filter_map(|_| {
            let c: web_sys::HtmlCanvasElement = doc.create_element("canvas").ok()?.unchecked_into();
            c.set_width(160);
            c.set_height(90);
            strip.append_child(&c).ok()?;
            Some(c)
        })
        .collect();
    let at = move |i: usize| (i as f64 + 0.5) / count as f64 * duration_ms as f64 / 1000.0;
    let next = Rc::new(Cell::new(0usize));

    let on_seeked = {
        let video = video.clone();
        let next = next.clone();
        Closure::<dyn FnMut()>::new(move || {
            let i = next.get();
            if let Some(canvas) = canvases.get(i) {
                let (w, h) = (video.video_width(), video.video_height());
                if w > 0 && h > 0 {
                    canvas.set_width(90 * w / h);
                    canvas.set_height(90);
                }
                if let Ok(Some(ctx)) = canvas.get_context("2d") {
                    let ctx: web_sys::CanvasRenderingContext2d = ctx.unchecked_into();
                    let _ = ctx.draw_image_with_html_video_element_and_dw_and_dh(
                        &video,
                        0.0,
                        0.0,
                        canvas.width() as f64,
                        canvas.height() as f64,
                    );
                }
            }
            next.set(i + 1);
            if i + 1 < count {
                video.set_current_time(at(i + 1));
            } else {
                // Done: let go of the file.
                video.remove_attribute("src").ok();
                video.load();
            }
        })
    };
    let on_loaded = {
        let video = video.clone();
        Closure::<dyn FnMut()>::new(move || video.set_current_time(at(0)))
    };
    let _ = video.add_event_listener_with_callback("seeked", on_seeked.as_ref().unchecked_ref());
    let _ = video.add_event_listener_with_callback("loadeddata", on_loaded.as_ref().unchecked_ref());
    // The listeners live as long as the hidden video does.
    on_seeked.forget();
    on_loaded.forget();
    video.set_src(&src);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_parts_and_time() {
        let mut p = Plan::default();
        p.set_trim(Kind::Start, 1000, 10_000);
        p.set_trim(Kind::End, 9000, 10_000);
        p.splits.push(4000);
        p.edits.push(Edit { kind: Kind::Cut, start: 5000, end: 6000 });
        assert_eq!(p.cuts(), vec![(0, 1000), (5000, 6000), (9000, 10_000)]);
        assert_eq!(p.parts(10_000), vec![(1000, 4000), (4000, 5000), (6000, 9000)]);
        let cuts = p.cuts();
        assert_eq!(to_edited(&cuts, 0), 0);
        assert_eq!(to_edited(&cuts, 1500), 500);
        assert_eq!(to_edited(&cuts, 5500), 4000);
        assert_eq!(to_edited(&cuts, 7000), 5000);
        assert_eq!(removed(&cuts), 3000);
    }

    #[test]
    fn saved_cuts_are_sorted_into_kinds() {
        let p = Plan::from_saved(&[(0, 500), (2000, 3000), (4000, 4500), (9000, 10_000)], &[(4010, 4490)], 10_000);
        let kinds: Vec<Kind> = p.edits.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![Kind::Start, Kind::Cut, Kind::Pause, Kind::End]);
        assert!(p.has_pauses());
        assert_eq!(p.trim_start(), 500);
        assert_eq!(p.trim_end(10_000), 9000);
    }
}
