//! Public share page on the watch host. No login; only videos set to "public".

use std::time::Duration;

use leptos::prelude::*;
use leptos_meta::{Meta, Title};
use leptos_router::hooks::use_params_map;

use super::{
    comments::{CommentTarget, CommentsTab},
    engage::{Engage, Engagement},
    overview::{poll_overview, OverviewTab, PlayerClock, TranscriptTab},
    Player, PlayerChapters, PlayerMarks,
};
use crate::{
    api::{public_comments, public_overview, public_video, SharedVideo},
    format,
    ui::{copy_with_toast, use_toasts, Avatar, Icon, Logo},
};

#[component]
pub fn SharePage() -> impl IntoView {
    let params = use_params_map();
    let token = Memo::new(move |_| params.read().get("token").unwrap_or_default());
    let video = Resource::new(move || token.get(), public_video);
    // Owned by the page so they survive the view below being rebuilt while they load.
    provide_context(PlayerClock(RwSignal::new(0.0)));
    provide_context(PlayerMarks(RwSignal::new(vec![])));
    let ov = Resource::new(move || token.get(), public_overview);
    poll_overview(ov);
    provide_context(PlayerChapters(Signal::derive(move || ov.get().and_then(Result::ok).map(|o| o.chapters).unwrap_or_default())));
    let thread = Resource::new(move || token.get(), public_comments);

    Effect::new(move |_| {
        if let Some(Ok(Some(v))) = video.get() {
            if v.playback_url.is_none() && v.status != "failed" {
                super::after(Duration::from_secs(2), move || {
                    video.refetch();
                    ov.refetch();
                });
            }
        }
    });

    view! {
        <Meta name="robots" content="noindex, nofollow"/>
        <Meta name="referrer" content="no-referrer"/>
        <div class="public-page">
            <header class="public-top"><div class="public-top-in"><Logo/></div></header>
            <main class="public-main">
                <Transition fallback=|| ()>
                    {move || Suspend::new(async move {
                        match video.await {
                            Ok(Some(v)) => view! { <PublicView v ov thread/> }.into_any(),
                            _ => view! {
                                <Title text="Video not found"/>
                                <div class="empty">
                                    <div class="empty-icon"><Icon name="lock" size=24/></div>
                                    <h2>"This video isn't available"</h2>
                                    <p>"The link may have been turned off or replaced by a new one. Ask the person who shared it for a new link."</p>
                                </div>
                            }
                            .into_any(),
                        }
                    })}
                </Transition>
            </main>
            <footer class="public-foot">"Recorded with " <Logo/></footer>
        </div>
    }
}

#[component]
fn PublicView(
    v: SharedVideo,
    ov: Resource<Result<crate::api::AiOverview, ServerFnError>>,
    thread: Resource<Result<crate::api::CommentThread, ServerFnError>>,
) -> impl IntoView {
    let toasts = use_toasts();
    let duration = format::duration(v.duration_ms);
    let description = if duration.is_empty() {
        format!("A video by {}", v.owner_name)
    } else {
        format!("A {duration} video by {}", v.owner_name)
    };
    let page_url = StoredValue::new(v.page_url.clone());
    let token = StoredValue::new(v.page_url.rsplit('/').next().unwrap_or_default().to_string());
    let tab = RwSignal::new("overview");
    let allow_comments = v.public_comments;
    let comment_count = RwSignal::new(v.comment_count);
    let file_stem = v.title.clone();
    view! {
        <Title text=v.title.clone()/>
        <Meta name="description" content=description.clone()/>
        <Meta property="og:type" content="video.other"/>
        <Meta property="og:site_name" content="Gigaleads Share"/>
        <Meta property="og:title" content=v.title.clone()/>
        <Meta property="og:description" content=description/>
        <Meta property="og:url" content=v.page_url.clone()/>
        <Meta name="twitter:card" content="summary_large_image"/>
        {v.preview_image_url.clone().map(|u| view! {
            <Meta property="og:image" content=u.clone()/>
            <Meta name="twitter:image" content=u/>
        })}
        <div class="public-grid">
        <div class="public-video">
        <div class="public-head">
            <div class="vh-text">
                <h1 class="title">{v.title.clone()}</h1>
                <div class="vh-meta">
                    <Avatar name=v.owner_name.clone() size=24/>
                    <span class="strong">{v.owner_name.clone()}</span>
                    <span class="sep">"·"</span>
                    <span>{format::relative(v.created_at, v.now_ms)}</span>
                    {(!duration.is_empty()).then(|| view! {
                        <span class="sep">"·"</span>
                        <span class="mono">{duration.clone()}</span>
                    })}
                </div>
            </div>
            <button class="btn" on:click=move |_| copy_with_toast(page_url.get_value(), toasts, "Link copied")>
                <Icon name="link" size=18/>
                "Copy link"
            </button>
        </div>
        <Player
            src=v.playback_url.clone()
            poster=v.poster_url.clone()
            status=v.status.clone()
            captions=v.captions_url.clone()
            captions_lang=v.captions_lang.clone()
            duration_ms=v.duration_ms
            on_watch=Some(Engage::Public { token: token.get_value() }.view_reporter())
        />
        {(v.playback_url.is_some()).then(|| view! {
            <Engagement
                engage=Engage::Public { token: token.get_value() }
                duration_ms=v.duration_ms
                comments=Signal::derive(move || thread.get().and_then(Result::ok).map(|t| t.comments).unwrap_or_default())
                on_comment=allow_comments.then(|| Callback::new(move |_| { thread.refetch(); tab.set("comments") }))
            />
        })}
        </div>
        <aside class="video-aside public-aside">
            <div class="tabs" role="tablist">
                <button role="tab" class:active=move || tab.get() == "overview" on:click=move |_| tab.set("overview")>
                    "Summary"
                </button>
                <button role="tab" class:active=move || tab.get() == "transcript" on:click=move |_| tab.set("transcript")>
                    "Transcript"
                </button>
                {allow_comments.then(|| view! {
                    <button role="tab" class:active=move || tab.get() == "comments" on:click=move |_| { thread.refetch(); tab.set("comments") }>
                        "Comments"
                        <Show when=move || { comment_count.get() > 0 }>
                            <span class="tab-count">{move || comment_count.get()}</span>
                        </Show>
                    </button>
                })}
            </div>
            <div class="tab-body">
                {move || match tab.get() {
                    "overview" => view! { <OverviewTab ov/> }.into_any(),
                    "comments" => view! {
                        <CommentsTab thread target=CommentTarget::Public { token: token.get_value() } count=comment_count/>
                    }
                    .into_any(),
                    _ => view! { <TranscriptTab ov file_stem=file_stem.clone()/> }.into_any(),
                }}
            </div>
        </aside>
        </div>
    }
}
