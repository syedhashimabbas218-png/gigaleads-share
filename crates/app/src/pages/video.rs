use std::time::Duration;

use leptos::{prelude::*, task::spawn_local};
use leptos_meta::Title;
use leptos_router::hooks::{use_navigate, use_params_map, use_query_map};

use super::{
    comments::{CommentTarget, CommentsTab},
    engage::{Engage, Engagement, ViewCount},
    err_text,
    overview::{poll_overview, OverviewTab, PlayerClock, TranscriptTab},
    shell::AppShell,
    Player, PlayerChapters, PlayerMarks,
};
use crate::{
    api::{
        delete_video, edits_saving, get_overview, get_video, list_comments, regenerate_overview, rename_video, rotate_link,
        set_public_comments, set_visibility, VideoDetail,
    },
    format,
    ui::{copy_with_toast, use_toasts, visibility_label, Avatar, Confirm, Icon, Menu, Modal, VisibilityChip},
};

/// Checks every few seconds whether saved edits are done, then reloads the video once.
fn wait_for_edits(id: String, alive: RwSignal<()>, done: impl Fn() + Copy + 'static) {
    set_timeout(
        move || {
            if alive.is_disposed() {
                return;
            }
            spawn_local(async move {
                let saving = edits_saving(id.clone()).await.unwrap_or(false);
                if alive.is_disposed() {
                    return;
                }
                if saving {
                    wait_for_edits(id, alive, done);
                } else {
                    done();
                }
            });
        },
        Duration::from_secs(3),
    );
}

#[component]
pub fn VideoPage() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let detail = Resource::new(move || id.get(), get_video);
    // Owned by the page, not the view below it: the view is rebuilt when the video changes
    // (say, saved edits are done), and the tabs may still be loading these at that moment.
    provide_context(PlayerClock(RwSignal::new(0.0)));
    provide_context(PlayerMarks(RwSignal::new(vec![])));
    let ov = Resource::new(move || id.get(), get_overview);
    poll_overview(ov);
    provide_context(PlayerChapters(Signal::derive(move || ov.get().and_then(Result::ok).map(|o| o.chapters).unwrap_or_default())));
    let thread = Resource::new(move || id.get(), list_comments);
    let toasts = use_toasts();

    // Poll until the first playable file exists (a second or two after "stop"), and while saved
    // edits are being made into the video. Edits move comments and transcript times, so those
    // reload too.
    Effect::new(move |_| {
        if let Some(Ok(d)) = detail.get() {
            if d.playback_url.is_none() && d.status != "failed" {
                super::after(Duration::from_secs(2), move || {
                    detail.refetch();
                    ov.refetch();
                });
            } else if d.saving_edits {
                // Owned by this effect run, so the polling stops if the page closes.
                wait_for_edits(d.id.clone(), RwSignal::new(()), move || {
                    detail.refetch();
                    ov.refetch();
                    thread.refetch();
                });
            }
        }
    });
    let query = use_query_map();

    // Arriving straight from the recorder.
    Effect::new(move |_| {
        let q = query.read_untracked();
        if q.get("new").is_some() {
            toasts.show(if q.get("copied").is_some() { "Video ready. Link copied to clipboard" } else { "Your video is ready" });
        }
    });


    view! {
        <AppShell>
            <Transition fallback=|| view! { <div class="video-layout"><div class="video-main"><div class="pframe placeholder shimmer"></div></div></div> }>
                {move || Suspend::new(async move {
                    match detail.await {
                        Ok(d) => view! { <VideoView d ov thread/> }.into_any(),
                        Err(e) => view! {
                            <Title text="Not found"/>
                            <div class="empty">
                                <div class="empty-icon"><Icon name="film" size=24/></div>
                                <h2>{err_text(e)}</h2>
                                <p>"It may have been deleted, or it's private to someone else."</p>
                                <a class="btn" href="/">"Back to your library"</a>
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
fn VideoView(
    d: VideoDetail,
    ov: Resource<Result<crate::api::AiOverview, ServerFnError>>,
    thread: Resource<Result<crate::api::CommentThread, ServerFnError>>,
) -> impl IntoView {
    let toasts = use_toasts();
    let navigate = use_navigate();
    let query = use_query_map();

    let id = StoredValue::new(d.id.clone());
    let team_url = StoredValue::new(d.team_url.clone());
    let download_url = StoredValue::new(d.download_url.clone());
    let title = RwSignal::new(d.title.clone());
    let saved_title = RwSignal::new(d.title.clone());
    let visibility = RwSignal::new(d.visibility.clone());
    let public_url = RwSignal::new(d.public_url.clone());
    let public_comments = RwSignal::new(d.public_comments);
    let comment_count = RwSignal::new(d.comment_count);
    let is_mine = d.is_mine;
    let tab = RwSignal::new("overview");
    let share_open = RwSignal::new(false);
    let menu_open = RwSignal::new(false);
    let delete_open = RwSignal::new(false);
    let reset_open = RwSignal::new(false);

    let on_comment = Callback::new(move |_| {
        thread.refetch();
        tab.set("comments");
        set_timeout(
            move || {
                if let Ok(Some(el)) = document().query_selector(".composer textarea") {
                    let el: web_sys::HtmlElement = wasm_bindgen::JsCast::unchecked_into(el);
                    let _ = el.focus();
                }
            },
            Duration::from_millis(60),
        );
    });

    // `?t=42` (search results, shared moments): start there via a media fragment (`#t=42`).
    let start_at = query.read_untracked().get("t").and_then(|t| t.parse::<f64>().ok()).filter(|t| *t > 0.0);
    let playback_src = d.playback_url.clone().map(|u| match start_at {
        Some(t) => format!("{u}#t={t}"),
        None => u,
    });

    let save_title = move || {
        let t = title.get_untracked();
        if t.trim() == saved_title.get_untracked() {
            return;
        }
        spawn_local(async move {
            match rename_video(id.get_value(), t).await {
                Ok(clean) => {
                    title.set(clean.clone());
                    saved_title.set(clean);
                    toasts.show("Title saved");
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    };

    let change_visibility = move |v: &'static str| {
        if visibility.get_untracked() == v {
            return;
        }
        spawn_local(async move {
            match set_visibility(id.get_value(), v.to_string()).await {
                Ok(d) => {
                    visibility.set(d.visibility);
                    public_url.set(d.public_url);
                    toasts.show(match v {
                        "public" => "Anyone with the link can watch",
                        "team" => "Shared with your team",
                        _ => "Only you can watch now",
                    });
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    };

    let toggle_public_comments = move |on: bool| {
        spawn_local(async move {
            match set_public_comments(id.get_value(), on).await {
                Ok(on) => {
                    public_comments.set(on);
                    toasts.show(if on { "People with the link can comment" } else { "Comments from the public link are off" });
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    };

    let copy_main = move |_| {
        let link = public_url.get_untracked().unwrap_or_else(|| team_url.get_value());
        copy_with_toast(link, toasts, "Link copied");
    };

    let on_reset = Callback::new(move |_| {
        spawn_local(async move {
            match rotate_link(id.get_value()).await {
                Ok(d) => {
                    public_url.set(d.public_url);
                    toasts.show("New public link created. The old one no longer works");
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    });

    let on_regenerate = Callback::new(move |_| {
        spawn_local(async move {
            match regenerate_overview(id.get_value()).await {
                Ok(()) => {
                    toasts.show("Generating a new AI overview");
                    ov.refetch();
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    });

    let on_use_title = Callback::new(move |t: String| {
        spawn_local(async move {
            match rename_video(id.get_value(), t).await {
                Ok(clean) => {
                    title.set(clean.clone());
                    saved_title.set(clean);
                    toasts.show("Title updated");
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    });

    let on_delete = Callback::new(move |_| {
        let navigate = navigate.clone();
        spawn_local(async move {
            match delete_video(id.get_value()).await {
                Ok(()) => navigate("/", Default::default()),
                Err(e) => toasts.show(err_text(e)),
            }
        });
    });

    let owner = if is_mine { "You".to_string() } else { d.owner_name.clone() };
    let when = format::relative(d.created_at, d.now_ms);
    let length = format::duration(d.duration_ms);
    let edit_href = format!("/v/{}/edit", d.id);
    // Straight from the recorder: offer a trim before the link goes out.
    let fresh = is_mine && query.read_untracked().get("new").is_some() && d.removed_ms == 0 && !d.saving_edits;
    let details = StoredValue::new(d.clone());

    let tab_button = move |key: &'static str, label: &'static str| {
        view! {
            <button
                role="tab"
                class:active=move || tab.get() == key
                on:click=move |_| {
                    if key == "comments" {
                        thread.refetch();
                    }
                    tab.set(key);
                }
            >
                {label}
                {(key == "comments").then(|| view! {
                    <Show when=move || { comment_count.get() > 0 }>
                        <span class="tab-count">{move || comment_count.get()}</span>
                    </Show>
                })}
            </button>
        }
    };

    view! {
        <Title text=move || saved_title.try_get().unwrap_or_default()/>
        <div class="video-layout">
            <section class="video-main">
                <a class="back" href="/"><Icon name="chevron-left" size=16/>"Home"</a>
                <div class="video-header">
                    <div class="vh-text">
                        {if is_mine {
                            view! {
                                <textarea
                                    class="title-input"
                                    aria-label="Title"
                                    maxlength="200"
                                    rows="1"
                                    spellcheck="false"
                                    prop:value=move || title.get()
                                    on:input=move |ev| title.set(event_target_value(&ev))
                                    on:blur=move |_| save_title()
                                    on:keydown=move |ev| {
                                        if ev.key() == "Enter" {
                                            ev.prevent_default();
                                            save_title();
                                        }
                                    }
                                >
                                    {d.title.clone()}
                                </textarea>
                            }
                            .into_any()
                        } else {
                            view! { <h1 class="title">{d.title.clone()}</h1> }.into_any()
                        }}
                        <div class="vh-meta">
                            <Avatar name=d.owner_name.clone() size=24/>
                            <span class="strong">{owner}</span>
                            <span class="sep">"·"</span>
                            <span>{when}</span>
                            {(!length.is_empty()).then(|| view! { <span class="sep">"·"</span><span class="mono">{length.clone()}</span> })}
                            {(!is_mine).then(|| view! { <ViewCount video_id=d.id.clone() count=d.view_count is_mine/> })}
                            <VisibilityChip visibility=visibility/>
                            {(d.removed_ms > 0).then(|| view! { <span class="chip accent"><Icon name="scissors" size=12/>"Edited"</span> })}
                        </div>
                    </div>
                    <div class="vh-actions">
                        {is_mine.then(|| view! { <ViewCount video_id=d.id.clone() count=d.view_count is_mine/> })}
                        <button class="btn primary" on:click=move |_| share_open.set(true)>
                            <Icon name="share" size=18/>
                            "Share"
                        </button>
                        {is_mine.then(|| view! {
                            <a class="btn" href=edit_href.clone()>
                                <Icon name="scissors" size=18/>
                                "Edit"
                            </a>
                        })}
                        <button class="btn hide-sm" on:click=copy_main>
                            <Icon name="link" size=18/>
                            "Copy link"
                        </button>
                        <Menu open=menu_open>
                            {move || download_url.get_value().map(|u| view! {
                                <a class="menu-item" href=u download="" rel="external">
                                    <Icon name="download" size=16/>
                                    "Download video"
                                </a>
                            })}
                            {is_mine.then(|| view! {
                                <button class="menu-item danger" on:click=move |_| delete_open.set(true)>
                                    <Icon name="trash" size=16/>
                                    "Delete video"
                                </button>
                            })}
                        </Menu>
                    </div>
                </div>
                {fresh.then(|| {
                    let href = edit_href.clone();
                    view! {
                        <div class="edit-banner fresh" role="status">
                            <Icon name="scissors" size=16/>
                            <span>"Your link is ready. Want to trim it before you send it?"</span>
                            <a class="btn small" href=href>"Edit video"</a>
                        </div>
                    }
                })}
                {d.saving_edits.then(|| view! {
                    <div class="edit-banner" role="status">
                        <div class="spinner"></div>
                        <span>"Saving your edits into the video. The link already works; it shows the edited version in a minute."</span>
                    </div>
                })}
                {d.edit_error.clone().map(|e| view! {
                    <div class="edit-banner error" role="alert">
                        <Icon name="alert" size=16/>
                        <span>{e}</span>
                    </div>
                })}
                <Player
                    src=playback_src
                    poster=d.thumbnail_url.clone()
                    status=d.status.clone()
                    captions=d.captions_url.clone()
                    captions_lang=d.captions_lang.clone()
                    duration_ms=d.duration_ms
                    on_watch=(!is_mine).then(|| Engage::Team { video_id: d.id.clone() }.view_reporter())
                />
                {(d.playback_url.is_some()).then(|| view! {
                    <Engagement
                        engage=Engage::Team { video_id: d.id.clone() }
                        duration_ms=d.duration_ms
                        comments=Signal::derive(move || thread.get().and_then(Result::ok).map(|t| t.comments).unwrap_or_default())
                        on_comment=Some(on_comment)
                    />
                })}
            </section>

            <aside class="video-aside">
                <div class="tabs" role="tablist">
                    {tab_button("overview", "Summary")}
                    {tab_button("transcript", "Transcript")}
                    {tab_button("comments", "Comments")}
                    {tab_button("details", "Details")}
                </div>
                <div class="tab-body">
                    {move || match tab.get() {
                        "overview" => view! {
                            <OverviewTab
                                ov
                                on_regenerate=is_mine.then_some(on_regenerate)
                                on_use_title=is_mine.then_some(on_use_title)
                                current_title=Some(saved_title)
                            />
                        }
                        .into_any(),
                        "transcript" => view! { <TranscriptTab ov file_stem=saved_title.get_untracked()/> }.into_any(),
                        "comments" => view! {
                            <CommentsTab thread target=CommentTarget::Team { video_id: id.get_value() } count=comment_count/>
                        }
                        .into_any(),
                        _ => details.with_value(|d| {
                            let resolution = match (d.width, d.height) {
                                (Some(w), Some(h)) => format!("{w} × {h}"),
                                _ => "—".into(),
                            };
                            view! {
                                <dl class="details">
                                    <div><dt>"Length"</dt><dd>{match format::duration(d.duration_ms) { s if s.is_empty() => "—".into(), s => s }}</dd></div>
                                    <div><dt>"Recorded"</dt><dd>{format::date(d.created_at)}</dd></div>
                                    <div><dt>"By"</dt><dd>{d.owner_name.clone()}</dd></div>
                                    <div><dt>"Resolution"</dt><dd>{resolution}</dd></div>
                                    <div><dt>"File size"</dt><dd>{format::size(d.size_bytes)}</dd></div>
                                </dl>
                                {d.download_url.clone().map(|u| view! {
                                    <a class="btn block" href=u download="" rel="external">
                                        <Icon name="download" size=16/>
                                        "Download video"
                                    </a>
                                })}
                            }
                            .into_any()
                        }),
                    }}
                </div>
            </aside>
        </div>

        <Modal open=share_open title="Share this video">
            <div class="share-panel">
                {if is_mine {
                    view! {
                        <div class="field-label">"Who can watch"</div>
                        <div class="radio-list">
                            {["private", "team", "public"]
                                .into_iter()
                                .map(|v| {
                                    let (icon, label) = visibility_label(v);
                                    let desc = match v {
                                        "private" => "Private to you",
                                        "team" => "Anyone signed in to Gigaleads Share",
                                        _ => "Works for people outside your company",
                                    };
                                    view! {
                                        <button
                                            class="radio-card"
                                            class:selected=move || visibility.get() == v
                                            on:click=move |_| change_visibility(v)
                                        >
                                            <span class="rc-icon"><Icon name=icon/></span>
                                            <span class="rc-text">
                                                <span class="rc-title">{label}</span>
                                                <span class="rc-desc">{desc}</span>
                                            </span>
                                            <span class="rc-check"><Icon name="check" size=16/></span>
                                        </button>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                    .into_any()
                } else {
                    view! {
                        <p class="hint">
                            <Icon name="users" size=14/>
                            {format!("Shared with your team by {}", details.with_value(|d| d.owner_name.clone()))}
                        </p>
                    }
                    .into_any()
                }}
                <Show when=move || visibility.get() != "private">
                    <div class="field-label">"Team link"</div>
                    <div class="copy-field team-link">
                        <input readonly value=team_url.get_value()/>
                        <button class="btn" on:click=move |_| copy_with_toast(team_url.get_value(), toasts, "Team link copied")>
                            <Icon name="copy" size=15/>
                            "Copy"
                        </button>
                    </div>
                </Show>
                {move || public_url.get().map(|u| {
                    let copy_u = u.clone();
                    view! {
                        <div class="field-label">"Public link"</div>
                        <div class="copy-field public-link">
                            <input readonly value=u/>
                            <button class="btn primary" on:click=move |_| copy_with_toast(copy_u.clone(), toasts, "Public link copied")>
                                <Icon name="copy" size=15/>
                                "Copy"
                            </button>
                        </div>
                        <p class="hint">"Anyone with this link can watch. No login needed."</p>
                        {is_mine.then(|| view! {
                            <label class="switch-row">
                                <span class="switch-text">
                                    <span class="rc-title">"Allow comments"</span>
                                    <span class="rc-desc">"People with the link can comment, with their name"</span>
                                </span>
                                <input
                                    type="checkbox"
                                    class="switch"
                                    aria-label="Allow comments from people with the link"
                                    prop:checked=move || public_comments.get()
                                    on:change=move |ev| toggle_public_comments(event_target_checked(&ev))
                                />
                            </label>
                            <button class="link-btn" on:click=move |_| reset_open.set(true)>
                                <Icon name="refresh" size=14/>
                                "Reset public link"
                            </button>
                        })}
                    }
                })}
                <Show when=move || visibility.get() == "private">
                    <p class="hint"><Icon name="lock" size=14/>"Only you can watch this video."</p>
                </Show>
            </div>
        </Modal>
        <Confirm
            open=delete_open
            title="Delete this video?"
            body="It's removed for everyone, including people with the public link. This can't be undone."
            confirm="Delete video"
            danger=true
            on_confirm=on_delete
        />
        <Confirm
            open=reset_open
            title="Reset the public link?"
            body="Anyone using the current link loses access. You'll get a new link to share."
            confirm="Reset link"
            on_confirm=on_reset
        />
    }
}
