use std::time::Duration;

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_query_map;

use super::{err_text, shell::AppShell};
use crate::{
    api::{list_videos, search_videos, Library, SearchHit, VideoCard},
    format,
    ui::{copy_with_toast, use_toasts, Avatar, Icon},
};

#[component]
pub fn LibraryPage() -> impl IntoView {
    let query = use_query_map();
    let view_param = Memo::new(move |_| query.read().get("view").unwrap_or_default());
    let search = RwSignal::new(String::new());
    let lib = Resource::new(|| (), |_| list_videos());

    // Keep refreshing while something is processing.
    Effect::new(move |_| {
        if let Some(Ok(data)) = lib.get() {
            if data.videos.iter().any(|v| v.status == "processing") {
                set_timeout(move || lib.refetch(), Duration::from_secs(3));
            }
        }
    });

    let heading = move || match view_param.get().as_str() {
        "mine" => "My videos",
        "public" => "Shared publicly",
        _ => "Library",
    };

    view! {
        <Title text=move || heading().to_string()/>
        <AppShell>
            <header class="page-header">
                <h1>{heading}</h1>
                <label class="search">
                    <Icon name="search" size=16/>
                    <input type="search" placeholder="Search videos" aria-label="Search videos" bind:value=search/>
                </label>
            </header>
            <Transition fallback=|| view! { <SkeletonGrid/> }>
                {move || Suspend::new(async move {
                    match lib.await {
                        Ok(data) => view! { <Grid data view_param search/> }.into_any(),
                        Err(e) => view! { <p class="error-text">{err_text(e)}</p> }.into_any(),
                    }
                })}
            </Transition>
        </AppShell>
    }
}

#[component]
fn Grid(data: Library, view_param: Memo<String>, search: RwSignal<String>) -> impl IntoView {
    let now_ms = data.now_ms;
    let all = StoredValue::new(data.videos);
    let total = all.with_value(|v| v.len());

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

    let visible = move || {
        let q = search.get().trim().to_lowercase();
        let view = view_param.get();
        let hits: Vec<SearchHit> = if q.is_empty() { Vec::new() } else { hits.get().unwrap_or_default() };
        all.with_value(|videos| {
            videos
                .iter()
                .filter(|v| match view.as_str() {
                    "mine" => v.is_mine,
                    "public" => v.visibility == "public",
                    _ => true,
                })
                .filter_map(|v| {
                    let hit = hits.iter().find(|h| h.video_id == v.id).cloned();
                    let text_match = q.is_empty() || v.title.to_lowercase().contains(&q) || v.owner_name.to_lowercase().contains(&q);
                    (text_match || hit.is_some()).then(|| (v.clone(), hit))
                })
                .collect::<Vec<_>>()
        })
    };

    view! {
        {move || {
            let list = visible();
            if total == 0 {
                view! {
                    <div class="empty big">
                        <div class="empty-art"><Icon name="video" size=34/></div>
                        <h2>"Record your first video"</h2>
                        <p>"Capture your screen, camera and voice. The link is ready the moment you stop."</p>
                        <a class="btn primary lg" href="/record"><Icon name="plus" size=16/>"New video"</a>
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
                    <p class="count">{format!("{} video{}", list.len(), if list.len() == 1 { "" } else { "s" })}</p>
                    <div class="vgrid">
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
        "processing" => Some(("Processing", true)),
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
            <a class="vthumb" href=href.clone() aria-label=v.title.clone()>
                {match v.thumbnail_url {
                    Some(u) => view! { <img src=u alt="" loading="lazy"/> }.into_any(),
                    None => view! { <div class="vthumb-empty"><Icon name="video" size=26/></div> }.into_any(),
                }}
                {state.map(|(label, spin)| view! {
                    <span class="vstate">
                        {spin.then(|| view! { <span class="spinner xs"></span> })}
                        {label}
                    </span>
                })}
                <span class="vplay"><Icon name="play" size=20/></span>
                {(!duration.is_empty()).then(|| view! { <span class="vdur">{duration}</span> })}
            </a>
            <button
                class="vcopy"
                title="Copy link"
                aria-label="Copy link"
                on:click=move |_| copy_with_toast(link.get_value(), toasts, "Link copied")
            >
                <Icon name="link" size=15/>
            </button>
            <div class="vinfo">
                <a class="vtitle" href=href>{v.title.clone()}</a>
                <div class="vsub">
                    <Avatar name=v.owner_name.clone() size=20/>
                    <span class="vowner">{owner}</span>
                    <span class="sep">"·"</span>
                    <span>{format::relative(v.created_at, now_ms)}</span>
                    {vis_icon.map(|(icon, title)| view! { <span class="vvis" title=title><Icon name=icon size=13/></span> })}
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
                            <span class="ts">{format!("{}:{:02}", secs / 60, secs % 60)}</span>
                            <span class="vhit-text">{format!("“{}”", h.snippet)}</span>
                        </a>
                    }
                })}
            </div>
        </article>
    }
}

#[component]
fn SkeletonGrid() -> impl IntoView {
    view! {
        <p class="count">"\u{00a0}"</p>
        <div class="vgrid">
            {(0..8).map(|_| view! {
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
