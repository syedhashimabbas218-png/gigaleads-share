//! What viewers do with a video: views (who watched), emoji reactions, and the timeline under the
//! player that marks where people reacted and commented.

use std::{collections::BTreeMap, time::Duration};

use leptos::{prelude::*, task::spawn_local};

use super::{
    err_text,
    overview::{seek, PlayerClock},
};
use crate::{
    api::{
        add_public_reaction, add_reaction, list_reactions, list_viewers, public_reactions, public_record_view, record_view,
        remove_public_reaction, remove_reaction, CommentView, ReactionView, Viewers, REACTIONS,
    },
    format, recorder,
    ui::{use_toasts, Avatar, Icon, Modal},
};

const VIEWER_KEY: &str = "reel:viewer";
pub const GUEST_NAME_KEY: &str = "reel:guest-name";

/// A random id this browser keeps, so someone watching the public link counts once and can take
/// back their own reactions. Browser only.
fn viewer_key() -> String {
    let k = recorder::get_stored(VIEWER_KEY);
    if (16..=40).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return k;
    }
    const CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let k: String = (0..22).map(|_| CHARS[(js_sys::Math::random() * 62.0) as usize % 62] as char).collect();
    recorder::set_stored(VIEWER_KEY, &k);
    k
}

fn stamp(ms: i64) -> String {
    let t = ms / 1000;
    format!("{}:{:02}", t / 60, t % 60)
}

/// Which page we're on: the team app (by video id) or the public link (by share token).
#[derive(Clone)]
pub enum Engage {
    Team { video_id: String },
    Public { token: String },
}

impl Engage {
    async fn reactions(self) -> Result<Vec<ReactionView>, ServerFnError> {
        match self {
            Engage::Team { video_id } => list_reactions(video_id).await,
            Engage::Public { token } => public_reactions(token, viewer_key()).await,
        }
    }
    async fn react(self, emoji: String, at: Option<i64>) -> Result<ReactionView, ServerFnError> {
        match self {
            Engage::Team { video_id } => add_reaction(video_id, emoji, at).await,
            Engage::Public { token } => {
                add_public_reaction(token, viewer_key(), recorder::get_stored(GUEST_NAME_KEY), emoji, at).await
            }
        }
    }
    async fn unreact(self, id: String) -> Result<(), ServerFnError> {
        match self {
            Engage::Team { .. } => remove_reaction(id).await,
            Engage::Public { token } => remove_public_reaction(token, viewer_key(), id).await,
        }
    }
    async fn watched(self, ms: i64, completed: bool) -> Result<(), ServerFnError> {
        match self {
            Engage::Team { video_id } => record_view(video_id, ms, completed).await,
            Engage::Public { token } => public_record_view(token, viewer_key(), ms, completed).await,
        }
    }

    /// For the player: reports how much has been watched (the server decides what counts).
    pub fn view_reporter(self) -> Callback<(i64, bool)> {
        let me = StoredValue::new(self);
        Callback::new(move |(ms, completed): (i64, bool)| {
            let e = me.get_value();
            spawn_local(async move {
                let _ = e.watched(ms, completed).await;
            });
        })
    }
}

/// Timeline of reactions and comments under the player, and the reaction bar.
#[component]
pub fn Engagement(
    engage: Engage,
    duration_ms: Option<i64>,
    /// Comments with timestamps get a marker.
    #[prop(into)]
    comments: Signal<Vec<CommentView>>,
) -> impl IntoView {
    let toasts = use_toasts();
    let clock = use_context::<PlayerClock>();
    let engage = StoredValue::new(engage);
    let reactions = RwSignal::new(Vec::<ReactionView>::new());
    let last = RwSignal::new(None::<ReactionView>);
    // Markers depend on data fetched in the browser; render them only once hydrated.
    let mounted = RwSignal::new(false);

    Effect::new(move |_| {
        mounted.set(true);
        spawn_local(async move {
            if let Ok(rs) = engage.get_value().reactions().await {
                reactions.set(rs);
            }
        });
    });

    let react = Callback::new(move |emoji: &'static str| {
        let at = clock.map(|c| (c.0.get_untracked() * 1000.0) as i64).filter(|ms| *ms > 0);
        spawn_local(async move {
            match engage.get_value().react(emoji.to_string(), at).await {
                Ok(r) => {
                    reactions.update(|rs| rs.push(r.clone()));
                    let id = r.id.clone();
                    last.set(Some(r));
                    set_timeout(
                        move || {
                            if last.get_untracked().is_some_and(|l| l.id == id) {
                                last.set(None);
                            }
                        },
                        Duration::from_secs(6),
                    );
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    });

    let undo = move |_| {
        let Some(r) = last.get_untracked() else { return };
        last.set(None);
        spawn_local(async move {
            match engage.get_value().unreact(r.id.clone()).await {
                Ok(()) => reactions.update(|rs| rs.retain(|x| x.id != r.id)),
                Err(e) => toasts.show(err_text(e)),
            }
        });
    };

    view! {
        {duration_ms.filter(|d| *d > 0).map(|d| view! { <Timeline duration_ms=d reactions comments mounted/> })}
        <div class="rx-row">
            <div class="rx-bar" role="group" aria-label="React">
                {REACTIONS
                    .into_iter()
                    .map(|emoji| {
                        let mine = Signal::derive(move || reactions.with(|rs| rs.iter().any(|r| r.emoji == emoji && r.is_mine)));
                        let count = Signal::derive(move || reactions.with(|rs| rs.iter().filter(|r| r.emoji == emoji).count()));
                        let who = Signal::derive(move || {
                            reactions.with(|rs| {
                                let mut names: Vec<&str> = vec![];
                                for r in rs.iter().filter(|r| r.emoji == emoji) {
                                    let n = if r.is_mine { "You" } else { r.author_name.as_str() };
                                    if !names.contains(&n) {
                                        names.push(n);
                                    }
                                }
                                match names.len() {
                                    0 => String::new(),
                                    1..=3 => names.join(", "),
                                    n => format!("{}, {} and {} more", names[0], names[1], n - 2),
                                }
                            })
                        });
                        view! { <ReactButton emoji mine count who on_react=react/> }
                    })
                    .collect_view()}
            </div>
            {move || last.get().map(|r| view! {
                <div class="rx-undo" role="status">
                    <span>{format!("You reacted {}", r.emoji)}{r.timestamp_ms.map(|t| format!(" at {}", stamp(t)))}</span>
                    <button class="link-btn" on:click=undo>"Undo"</button>
                </div>
            })}
        </div>
    }
}

#[component]
fn ReactButton(
    emoji: &'static str,
    mine: Signal<bool>,
    count: Signal<usize>,
    who: Signal<String>,
    on_react: Callback<&'static str>,
) -> impl IntoView {
    let floaters = RwSignal::new(Vec::<u32>::new());
    let next = StoredValue::new(0u32);
    view! {
        <button
            class="rx-btn"
            class:mine=move || mine.get()
            aria-label=format!("React with {emoji}")
            title=move || match who.get() {
                w if w.is_empty() => format!("React with {emoji}"),
                w => w,
            }
            on:click=move |_| {
                let n = next.get_value();
                next.set_value(n + 1);
                floaters.update(|f| f.push(n));
                set_timeout(move || floaters.update(|f| f.retain(|x| *x != n)), Duration::from_millis(1300));
                on_react.run(emoji);
            }
        >
            <span class="rx-emoji">{emoji}</span>
            <Show when=move || { count.get() > 0 }>
                <span class="rx-count">{move || count.get()}</span>
            </Show>
            <For
                each=move || floaters.get()
                key=|n| *n
                children=move |_| view! { <span class="rx-float" aria-hidden="true">{emoji}</span> }
            />
        </button>
    }
}

/// One marker on the timeline: everything of one kind within a small slice of the video.
#[derive(Clone, PartialEq)]
struct Mark {
    key: String,
    ms: i64,
    comment: bool,
    /// Emoji (reactions) or author name (comments) shown on the marker.
    face: String,
    count: usize,
    lines: Vec<String>,
}

/// (moment, emoji or author, tooltip line)
type MarkItem = (i64, String, String);

fn marks(duration_ms: i64, reactions: &[ReactionView], comments: &[CommentView]) -> Vec<Mark> {
    const SLICES: i64 = 40;
    let slice = |ms: i64| (ms.clamp(0, duration_ms) * SLICES / duration_ms).min(SLICES - 1);
    let mut buckets: BTreeMap<(bool, i64), Vec<MarkItem>> = BTreeMap::new();
    for r in reactions {
        if let Some(t) = r.timestamp_ms {
            let who = if r.is_mine { "You".to_string() } else { r.author_name.clone() };
            buckets.entry((false, slice(t))).or_default().push((t, r.emoji.clone(), format!("{} {who}", r.emoji)));
        }
    }
    for c in comments {
        if let Some(t) = c.timestamp_ms {
            let body: String = c.body.chars().take(90).collect();
            let more = if c.body.chars().count() > 90 { "…" } else { "" };
            buckets
                .entry((true, slice(t)))
                .or_default()
                .push((t, c.author_name.clone(), format!("{}: {body}{more}", c.author_name)));
        }
    }
    buckets
        .into_iter()
        .map(|((comment, s), mut items)| {
            items.sort_by_key(|i| i.0);
            let ms = items[0].0;
            let face = if comment {
                items[0].1.clone()
            } else {
                // The most used emoji in this slice.
                let mut tally: Vec<(&str, usize)> = vec![];
                for i in &items {
                    match tally.iter_mut().find(|t| t.0 == i.1) {
                        Some(t) => t.1 += 1,
                        None => tally.push((&i.1, 1)),
                    }
                }
                tally.iter().max_by_key(|t| t.1).map(|t| t.0.to_string()).unwrap_or_default()
            };
            let mut lines: Vec<String> = items.iter().take(6).map(|i| i.2.clone()).collect();
            if items.len() > 6 {
                lines.push(format!("+{} more", items.len() - 6));
            }
            Mark { key: format!("{comment}-{s}-{}", items.len()), ms, comment, face, count: items.len(), lines }
        })
        .collect()
}

#[component]
fn Timeline(
    duration_ms: i64,
    reactions: RwSignal<Vec<ReactionView>>,
    comments: Signal<Vec<CommentView>>,
    mounted: RwSignal<bool>,
) -> impl IntoView {
    let clock = use_context::<PlayerClock>();
    let all = Memo::new(move |_| {
        if !mounted.get() {
            return vec![];
        }
        reactions.with(|rs| comments.with(|cs| marks(duration_ms, rs, cs)))
    });
    let progress = move || {
        let secs = clock.map(|c| c.0.get()).unwrap_or(0.0);
        format!("{:.2}%", (secs * 1000.0 / duration_ms as f64 * 100.0).clamp(0.0, 100.0))
    };
    view! {
        <div class="timeline" class:empty=move || all.with(|m| m.is_empty())>
            <div class="tl-track"><div class="tl-fill" style:width=progress></div></div>
            <For each=move || all.get() key=|m| m.key.clone() let:m>
                <button
                    class="tl-mark"
                    class:is-comment=m.comment
                    style:left=format!("{:.2}%", m.ms as f64 / duration_ms as f64 * 100.0)
                    aria-label=format!("{} at {}", if m.comment { "Comment" } else { "Reaction" }, stamp(m.ms))
                    on:click=move |_| seek(m.ms)
                >
                    {if m.comment {
                        view! { <Avatar name=m.face.clone() size=18/> }.into_any()
                    } else {
                        view! { <span class="tl-emoji">{m.face.clone()}</span> }.into_any()
                    }}
                    {(m.count > 1).then(|| view! { <span class="tl-count">{m.count}</span> })}
                    <span class="tl-tip" role="tooltip">
                        <span class="tl-time">{stamp(m.ms)}</span>
                        {m.lines.iter().map(|l| view! { <span class="tl-line">{l.clone()}</span> }).collect_view()}
                    </span>
                </button>
            </For>
        </div>
    }
}

/// "12 views" in the video header. The owner can open it to see who watched.
#[component]
pub fn ViewCount(video_id: String, count: i64, is_mine: bool) -> impl IntoView {
    let open = RwSignal::new(false);
    let data = RwSignal::new(None::<Result<Viewers, String>>);
    let video_id = StoredValue::new(video_id);
    let label = match count {
        0 => "No views yet".to_string(),
        1 => "1 view".to_string(),
        n => format!("{n} views"),
    };
    let load = move |_| {
        open.set(true);
        spawn_local(async move {
            data.set(Some(list_viewers(video_id.get_value()).await.map_err(err_text)));
        });
    };
    if !is_mine {
        return (count > 0)
            .then(|| view! {
                <span class="sep">"·"</span>
                <span class="views"><Icon name="eye" size=14/>{label}</span>
            })
            .into_any();
    }
    view! {
        <span class="sep">"·"</span>
        <button class="views-btn" on:click=load title="See who watched">
            <Icon name="eye" size=14/>
            {label}
        </button>
        <Modal open title="Viewers">
            <div class="viewers">
                {move || match data.get() {
                    None => view! { <div class="spinner"></div> }.into_any(),
                    Some(Err(e)) => view! { <p class="hint">{e}</p> }.into_any(),
                    Some(Ok(v)) => view! { <ViewerList v/> }.into_any(),
                }}
            </div>
        </Modal>
    }
    .into_any()
}

#[component]
fn ViewerList(v: Viewers) -> impl IntoView {
    let now = v.now_ms;
    let summary = match (v.team.len(), v.outside) {
        (0, 0) => "Nobody has watched yet. Views count once someone watches for a few seconds.".to_string(),
        (t, 0) => format!("{t} {} watched.", if t == 1 { "person from your team" } else { "people from your team" }),
        (0, o) => format!("{o} {} watched through the public link.", if o == 1 { "person" } else { "people" }),
        (t, o) => format!("{t} from your team and {o} through the public link."),
    };
    view! {
        <p class="viewers-summary">{summary}</p>
        {(!v.team.is_empty()).then(|| view! {
            <div class="field-label">"Watched"</div>
            <ul class="viewer-list">
                {v.team.into_iter().map(|t| {
                    let status = if t.completed { "Watched it all".to_string() } else { format!("Watched {}%", t.percent) };
                    view! {
                        <li class="viewer" title=t.email.clone()>
                            <Avatar name=t.name.clone() size=32/>
                            <div class="viewer-main">
                                <div class="viewer-name">{t.name.clone()}</div>
                                <div class="viewer-sub">{status}" · "{format::relative(t.last_at, now)}</div>
                            </div>
                            <div class="viewer-bar" aria-hidden="true"><div style:width=format!("{}%", t.percent)></div></div>
                        </li>
                    }
                }).collect_view()}
            </ul>
        })}
        {(v.outside > 0).then(|| view! {
            <div class="viewer-outside">
                <span class="rc-icon"><Icon name="globe" size=16/></span>
                <span>{format!("{} outside the team", v.outside)}<span class="muted">" · public link, not signed in"</span></span>
            </div>
        })}
        {(!v.not_yet.is_empty()).then(|| view! {
            <div class="field-label">"Not watched yet"</div>
            <div class="not-yet">
                {v.not_yet.into_iter().map(|n| view! {
                    <span class="chip"><Avatar name=n.clone() size=18/>{n.clone()}</span>
                }).collect_view()}
            </div>
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reaction(emoji: &str, at: Option<i64>, mine: bool) -> ReactionView {
        ReactionView { id: format!("{emoji}{at:?}"), emoji: emoji.into(), author_name: "Sam".into(), is_mine: mine, timestamp_ms: at }
    }

    fn comment(at: Option<i64>, body: &str) -> CommentView {
        CommentView {
            id: body.into(),
            author_name: "Jan".into(),
            is_guest: true,
            is_mine: false,
            can_delete: false,
            body: body.into(),
            timestamp_ms: at,
            created_at: 0,
        }
    }

    #[test]
    fn timeline_groups_nearby_marks() {
        // 60 s video: 40 slices of 1.5 s.
        let rs = [reaction("🎉", Some(9_100), true), reaction("👍", Some(9_600), false), reaction("👍", Some(10_400), false), reaction("🔥", None, false)];
        let cs = [comment(Some(9_300), &"x".repeat(100)), comment(None, "general")];
        let m = marks(60_000, &rs, &cs);
        assert_eq!(m.len(), 2, "reactions and comments in the same moment are separate marks; untimed ones get none");
        let r = m.iter().find(|m| !m.comment).unwrap();
        assert_eq!((r.ms, r.face.as_str(), r.count), (9_100, "👍", 3), "starts at the first, shows the most used emoji");
        assert_eq!(r.lines, vec!["🎉 You", "👍 Sam", "👍 Sam"]);
        let c = m.iter().find(|m| m.comment).unwrap();
        assert!(c.lines[0].starts_with("Jan: xxx") && c.lines[0].ends_with('…') && c.lines[0].chars().count() == 96);
        // Moments past the end (a stale duration) still land on the bar.
        assert_eq!(marks(60_000, &[reaction("👀", Some(99_000), false)], &[]).len(), 1);
    }
}
