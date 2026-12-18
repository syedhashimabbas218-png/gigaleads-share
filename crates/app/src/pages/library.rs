use std::time::Duration;

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_query_map;

use super::{err_text, shell::AppShell};
use crate::{
    api::{list_activity, list_videos, search_videos, ActivityItem, Library, SearchHit, VideoCard},
    format,
    ui::{copy_with_toast, use_toasts, Avatar, Icon},
};

const LIST_KEY: &str = "gls.listView";

fn stamp(ms: i64) -> String {
    let t = ms / 1000;
    format!("{}:{:02}", t / 60, t % 60)
}

#[component]
pub fn LibraryPage() -> impl IntoView {
    let query = use_query_map();
    let view_param = Memo::new(move |_| query.read().get("view").unwrap_or_default());
    let search = Memo::new(move |_| query.read().get("q").unwrap_or_default());
    let lib = Resource::new(|| (), |_| list_videos());

    // Keep refreshing while something is processing.
    Effect::new(move |_| {
        if let Some(Ok(data)) = lib.get() {
            if data.videos.iter().any(|v| v.status == "processing") {
                super::after(Duration::from_secs(3), move || lib.refetch());
            }
        }
    });

    let heading = move || match view_param.get().as_str() {
        "mine" => "My videos",
        "team" => "From the team",
        "public" => "Shared publicly",
        _ => "Home",
    };

    view! {
        <Title text=move || view_param.try_get().map(|_| heading().to_string()).unwrap_or_default()/>
        <AppShell>
            <div class="home">
                <div class="home-main">
                    <Transition fallback=|| view! { <SkeletonGrid/> }>
                        {move || Suspend::new(async move {
                            match lib.await {
                                Ok(data) => view! { <Videos data view_param search heading=Signal::derive(heading)/> }.into_any(),
                                Err(e) => view! { <p class="error-text">{err_text(e)}</p> }.into_any(),
                            }
                        })}
                    </Transition>
                </div>
                <ActivityFeed/>
            </div>
        </AppShell>
    }
}

#[component]
fn Videos(data: Library, view_param: Memo<String>, search: Memo<String>, heading: Signal<&'static str>) -> impl IntoView {
    let now_ms = data.now_ms;
    let all = StoredValue::new(data.videos);
    let total = all.with_value(|v| v.len());
    let sort = RwSignal::new("newest".to_string());
    let list_mode = RwSignal::new(false);
    Effect::new(move |_| {
        let saved = window().local_storage().ok().flatten().and_then(|s| s.get_item(LIST_KEY).ok().flatten());
        list_mode.set(saved.as_deref() == Some("1"));
    });
    let set_list = move |on: bool| {
        list_mode.set(on);
        if let Some(s) = window().local_storage().ok().flatten() {
            let _ = s.set_item(LIST_KEY, if on { "1" } else { "0" });
        }
    };

    // Transcript matches come from the server; runs only in the browser, after typing.
    let hits = LocalResource::new(move || {
        let q = search.get();
        async move {
            if q.trim().chars().count() < 2 {
                return Vec::new();
            }
            search_videos(q).await.unwrap_or_default()
        }
    });

    let unwatched = move || {
        all.with_value(|videos| videos.iter().filter(|v| v.is_new).take(8).cloned().collect::<Vec<_>>())
    };

    let visible = move || {
        let q = search.get().trim().to_lowercase();
        let view = view_param.get();
        let hits: Vec<SearchHit> = if q.is_empty() { Vec::new() } else { hits.get().unwrap_or_default() };
        let mut list = all.with_value(|videos| {
            videos
                .iter()
                .filter(|v| match view.as_str() {
                    "mine" => v.is_mine,
                    "team" => !v.is_mine,
                    "public" => v.visibility == "public",
                    _ => true,
                })
                .filter_map(|v| {
                    let hit = hits.iter().find(|h| h.video_id == v.id).cloned();
                    let text_match = q.is_empty() || v.title.to_lowercase().contains(&q) || v.owner_name.to_lowercase().contains(&q);
                    (text_match || hit.is_some()).then(|| (v.clone(), hit))
                })
                .collect::<Vec<_>>()
        });
        match sort.get().as_str() {
            "oldest" => list.sort_by_key(|(v, _)| v.created_at),
            "views" => list.sort_by_key(|(v, _)| std::cmp::Reverse((v.view_count, v.created_at))),
            "comments" => list.sort_by_key(|(v, _)| std::cmp::Reverse((v.comment_count, v.created_at))),
            _ => list.sort_by_key(|(v, _)| std::cmp::Reverse(v.created_at)),
        }
        list
    };

    let chip = move |key: &'static str, label: &'static str| {
        let href = match key {
            "" => "/".to_string(),
            k => format!("/?view={k}"),
        };
        view! {
            <a class="filter-chip" class:active=move || view_param.get() == key href=href aria-current=move || (view_param.get() == key).then_some("page")>
                {label}
            </a>
        }
    };

    view! {
        <header class="home-head">
            <div>
                <h1>{move || if search.get().is_empty() { heading.get().to_string() } else { format!("Results for “{}”", search.get()) }}</h1>
                <p class="muted">{move || {
                    let n = visible().len();
                    format!("{n} video{}", if n == 1 { "" } else { "s" })
                }}</p>
            </div>
        </header>
        <Show when=move || view_param.get().is_empty() && search.get().is_empty() && !unwatched().is_empty()>
            <section class="unwatched" aria-label="Not watched yet">
                <h2 class="section-title">"Not watched yet"<span class="badge-new">{move || unwatched().len()}</span></h2>
                <div class="hscroll">
                    {move || unwatched().into_iter().map(|v| view! { <Card v now_ms hit=None/> }).collect_view()}
                </div>
            </section>
        </Show>
        <div class="filters">
            {chip("", "All")}
            {chip("mine", "Mine")}
            {chip("team", "From the team")}
            {chip("public", "Shared publicly")}
            <span class="spacer"></span>
            <label class="visually-hidden" for="sort">"Sort"</label>
            <select id="sort" class="select" on:change=move |ev| sort.set(event_target_value(&ev)) prop:value=move || sort.get()>
                <option value="newest">"Newest first"</option>
                <option value="oldest">"Oldest first"</option>
                <option value="views">"Most viewed"</option>
                <option value="comments">"Most comments"</option>
            </select>
            <div class="seg-toggle" role="group" aria-label="Layout">
                <button aria-label="Grid" aria-pressed=move || (!list_mode.get()).to_string() on:click=move |_| set_list(false)><Icon name="grid" size=16/></button>
                <button aria-label="List" aria-pressed=move || list_mode.get().to_string() on:click=move |_| set_list(true)><Icon name="list" size=16/></button>
            </div>
        </div>
        {move || {
            let list = visible();
            if total == 0 {
                view! {
                    <div class="empty big">
                        <div class="empty-art"><Icon name="video" size=34/></div>
                        <h2>"Record your first video"</h2>
                        <p>"Capture your screen, camera and voice. The link is ready the moment you stop."</p>
                        <a class="btn primary lg" href="/record"><span class="rec-glyph"></span>"Record a video"</a>
                    </div>
                }
                .into_any()
            } else if list.is_empty() {
                view! {
                    <div class="empty">
                        <div class="empty-icon"><Icon name="search" size=24/></div>
                        <h2>"No videos here"</h2>
                        <p>"Try another search or filter."</p>
                    </div>
                }
                .into_any()
            } else {
                view! {
                    <div class="vgrid" class:list=move || list_mode.get()>
                        {list.into_iter().map(|(v, hit)| view! { <Card v now_ms hit/> }).collect_view()}
                    </div>
                }
                .into_any()
            }
        }}
    }
}

#[component]
fn Card(v: VideoCard, now_ms: i64, hit: Option<SearchHit>) -> impl IntoView {
    let toasts = use_toasts();
    let href = format!("/v/{}", v.id);
    let link = StoredValue::new(v.link.clone());
    let owner = if v.is_mine { "You".to_string() } else { v.owner_name.clone() };
    let duration = format::duration(v.duration_ms);
    let state = match v.status.as_str() {
        "processing" => Some(("Getting your video ready", true)),
        "failed" => Some(("Failed", false)),
        _ => None,
    };
    let vis_icon = match v.visibility.as_str() {
        "private" => Some(("lock", "Only you")),
        "public" => Some(("globe", "Anyone with the link")),
        _ => None,
    };
    view! {
        <article class="vcard">
            <a class="vthumb" href=href.clone() tabindex="-1" aria-hidden="true">
                {match v.thumbnail_url {
                    Some(u) => view! { <img src=u alt="" loading="lazy"/> }.into_any(),
                    None => view! { <div class="vthumb-empty"><Icon name="video" size=26/></div> }.into_any(),
                }}
                {match state {
                    Some((label, spin)) => Some(view! {
                        <span class="vstate">
                            {spin.then(|| view! { <span class="spinner xs"></span> })}
                            {label}
                        </span>
                    }.into_any()),
                    None => v.is_new.then(|| view! { <span class="vnew badge-new">"New"</span> }.into_any()),
                }}
                <span class="vplay"><Icon name="play" size=20/></span>
                {(!duration.is_empty()).then(|| view! { <span class="vdur">{duration}</span> })}
            </a>
            <button
                class="vcopy"
                title="Copy link"
                aria-label="Copy link"
                on:click=move |_| copy_with_toast(link.get_value(), toasts, "Link copied")
            >
                <Icon name="link" size=16/>
            </button>
            <div class="vinfo">
                <a class="vtitle" href=href>{v.title.clone()}</a>
                <div class="vsub">
                    <Avatar name=v.owner_name.clone() size=20/>
                    <span class="vowner">{owner}</span>
                    <span class="sep">"·"</span>
                    <span>{format::relative(v.created_at, now_ms)}</span>
                    {vis_icon.map(|(icon, title)| view! { <span class="vvis" title=title aria-label=title><Icon name=icon size=13/></span> })}
                    <span class="vstats">
                        {(v.view_count > 0).then(|| view! {
                            <span class="vstat" title="Views"><Icon name="eye" size=13/>{v.view_count}</span>
                        })}
                        {(v.comment_count > 0).then(|| view! {
                            <span class="vstat" title="Comments"><Icon name="message" size=13/>{v.comment_count}</span>
                        })}
                    </span>
                </div>
                {hit.map(|h| {
                    let secs = h.start_ms / 1000;
                    view! {
                        <a class="vhit" href=format!("/v/{}?t={secs}", v.id)>
                            <span class="ts">{stamp(h.start_ms)}</span>
                            <span class="vhit-text">{format!("“{}”", h.snippet)}</span>
                        </a>
                    }
                })}
            </div>
        </article>
    }
}

#[component]
fn ActivityFeed() -> impl IntoView {
    let items = LocalResource::new(|| async { list_activity().await.unwrap_or_default() });
    let now = RwSignal::new(0i64);
    Effect::new(move |_| now.set(js_sys::Date::now() as i64));
    view! {
        <aside class="activity" aria-label="On your videos">
            <h2>"On your videos"</h2>
            <p class="muted">"Comments, reactions and views from others"</p>
            {move || match items.get() {
                None => view! { <div class="spinner" style="margin: 16px auto"></div> }.into_any(),
                Some(list) if list.is_empty() => view! {
                    <p class="muted" style="padding: 12px 0">"Nothing yet. Share a video and you'll see who watched and what they said here."</p>
                }
                .into_any(),
                Some(list) => view! {
                    <ul class="act-list">
                        {list.into_iter().map(|a| view! { <ActivityRow a now=now.get_untracked()/> }).collect_view()}
                    </ul>
                }
                .into_any(),
            }}
        </aside>
    }
}

#[component]
fn ActivityRow(a: ActivityItem, now: i64) -> impl IntoView {
    let href = match a.timestamp_ms {
        Some(t) => format!("/v/{}?t={}", a.video_id, t / 1000),
        None => format!("/v/{}", a.video_id),
    };
    let (verb, quote) = match a.kind.as_str() {
        "comment" => ("commented on", a.text.clone().map(|t| format!("“{t}”"))),
        "reaction" => ("reacted to", None),
        _ => ("watched", None),
    };
    let face = match a.kind.as_str() {
        "reaction" => view! { <span class="act-icon">{a.text.clone().unwrap_or_default()}</span> }.into_any(),
        _ if a.is_guest => view! { <span class="act-icon"><Icon name="globe" size=15/></span> }.into_any(),
        _ => view! { <Avatar name=a.who.clone() size=28/> }.into_any(),
    };
    let when = format::relative(a.at, now.max(a.at));
    view! {
        <li>
            <a class="act-item" href=href>
                {face}
                <span class="act-text">
                    <b>{a.who.clone()}</b>" "{verb}" "<b>{a.video_title.clone()}</b>
                    {quote.map(|q| view! { <span class="act-quote">{q}</span> })}
                    <span class="act-when">
                        {when}
                        {a.timestamp_ms.map(|t| format!(" · at {}", stamp(t)))}
                    </span>
                </span>
            </a>
        </li>
    }
}

#[component]
fn SkeletonGrid() -> impl IntoView {
    view! {
        <header class="home-head"><div><h1>"\u{00a0}"</h1></div></header>
        <div class="vgrid">
            {(0..6).map(|_| view! {
                <div class="vcard skeleton">
                    <div class="vthumb shimmer"></div>
                    <div class="vinfo">
                        <div class="line shimmer"></div>
                        <div class="line short shimmer"></div>
                    </div>
                </div>
            }).collect_view()}
        </div>
    }
}
