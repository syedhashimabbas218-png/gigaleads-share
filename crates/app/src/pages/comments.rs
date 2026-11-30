//! Comments tab: timestamped comments from the team, and from guests on the public link when
//! the owner allows it.

use leptos::{prelude::*, task::spawn_local};

use super::{
    err_text,
    overview::{seek, PlayerClock},
};
use crate::{
    api::{add_comment, add_public_comment, delete_comment, CommentThread, CommentView},
    format, recorder,
    ui::{use_toasts, Avatar, Confirm, Icon},
};

pub type ThreadResource = Resource<Result<CommentThread, ServerFnError>>;

/// Where comments are posted: the team app (by video id) or the public page (by share token).
#[derive(Clone)]
pub enum CommentTarget {
    Team { video_id: String },
    Public { token: String },
}

fn stamp(ms: i64) -> String {
    let t = ms / 1000;
    format!("{}:{:02}", t / 60, t % 60)
}

const GUEST_NAME_KEY: &str = "reel:guest-name";

#[component]
pub fn CommentsTab(thread: ThreadResource, target: CommentTarget, count: RwSignal<i64>) -> impl IntoView {
    let toasts = use_toasts();
    let clock = use_context::<PlayerClock>();
    let is_public = matches!(target, CommentTarget::Public { .. });
    let target = StoredValue::new(target);
    let body = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let attach_time = RwSignal::new(true);
    let posting = RwSignal::new(false);
    let pending_delete = RwSignal::new(None::<String>);
    let delete_open = RwSignal::new(false);

    // Guests: remember their name in this browser.
    Effect::new(move |_| {
        if is_public && name.get_untracked().is_empty() {
            name.set(recorder::get_stored(GUEST_NAME_KEY));
        }
    });

    let now_secs = move || clock.map(|c| c.0.get()).unwrap_or(0.0);
    let submit = move || {
        let text = body.get_untracked();
        if text.trim().is_empty() || posting.get_untracked() {
            return;
        }
        let at = attach_time.get_untracked().then(|| (now_secs() * 1000.0) as i64);
        let guest = name.get_untracked();
        posting.set(true);
        spawn_local(async move {
            let result = match target.get_value() {
                CommentTarget::Team { video_id } => add_comment(video_id, text, at).await,
                CommentTarget::Public { token } => {
                    recorder::set_stored(GUEST_NAME_KEY, &guest);
                    add_public_comment(token, guest, text, at).await
                }
            };
            posting.set(false);
            match result {
                Ok(_) => {
                    body.set(String::new());
                    count.update(|c| *c += 1);
                    thread.refetch();
                    toasts.show("Comment posted");
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    };

    let on_delete = Callback::new(move |_| {
        let Some(id) = pending_delete.get_untracked() else { return };
        spawn_local(async move {
            match delete_comment(id).await {
                Ok(()) => {
                    count.update(|c| *c = (*c - 1).max(0));
                    thread.refetch();
                    toasts.show("Comment deleted");
                }
                Err(e) => toasts.show(err_text(e)),
            }
        });
    });

    view! {
        <Transition fallback=|| view! { <div class="line shimmer"></div> }>
            {move || Suspend::new(async move {
                match thread.await {
                    Err(e) => view! { <p class="hint">{err_text(e)}</p> }.into_any(),
                    Ok(t) => {
                        let now_ms = t.now_ms;
                        view! {
                            {t.can_comment.then(|| view! {
                                <div class="composer">
                                    {is_public.then(|| view! {
                                        <input
                                            class="guest-name"
                                            type="text"
                                            placeholder="Your name"
                                            maxlength="60"
                                            aria-label="Your name"
                                            bind:value=name
                                        />
                                    })}
                                    <textarea
                                        rows="2"
                                        placeholder=if is_public { "Leave a comment for the team…" } else { "Add a comment…" }
                                        aria-label="Comment"
                                        maxlength="2000"
                                        prop:value=move || body.get()
                                        on:input=move |ev| body.set(event_target_value(&ev))
                                        on:keydown=move |ev| {
                                            if ev.key() == "Enter" && (ev.meta_key() || ev.ctrl_key()) {
                                                ev.prevent_default();
                                                submit();
                                            }
                                        }
                                    ></textarea>
                                    <div class="composer-row">
                                        <label class="at-toggle" class:on=move || attach_time.get()>
                                            <input type="checkbox" prop:checked=move || attach_time.get() on:change=move |ev| attach_time.set(event_target_checked(&ev))/>
                                            <Icon name="clock" size=13/>
                                            {move || format!("at {}", stamp((now_secs() * 1000.0) as i64))}
                                        </label>
                                        <button
                                            class="btn primary small"
                                            disabled=move || body.get().trim().is_empty() || posting.get() || (is_public && name.get().trim().is_empty())
                                            on:click=move |_| submit()
                                        >
                                            <Icon name="send" size=14/>
                                            "Comment"
                                        </button>
                                    </div>
                                </div>
                            })}
                            {if t.comments.is_empty() {
                                view! {
                                    <div class="ai-note">
                                        <span class="ai-note-icon"><Icon name="message" size=18/></span>
                                        <p>{if t.can_comment { "No comments yet. Share your thoughts or ask a question." } else { "Comments are turned off for this video." }}</p>
                                    </div>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <ol class="comment-list">
                                        {t.comments.into_iter().map(|c| view! { <CommentItem c now_ms pending_delete delete_open/> }).collect_view()}
                                    </ol>
                                }
                                .into_any()
                            }}
                        }
                        .into_any()
                    }
                }
            })}
        </Transition>
        <Confirm
            open=delete_open
            title="Delete this comment?"
            body="It's removed for everyone."
            confirm="Delete"
            danger=true
            on_confirm=on_delete
        />
    }
}

#[component]
fn CommentItem(c: CommentView, now_ms: i64, pending_delete: RwSignal<Option<String>>, delete_open: RwSignal<bool>) -> impl IntoView {
    let id = StoredValue::new(c.id.clone());
    let who = if c.is_mine { "You".to_string() } else { c.author_name.clone() };
    view! {
        <li class="comment">
            <Avatar name=c.author_name.clone() size=28/>
            <div class="comment-main">
                <div class="comment-head">
                    <span class="strong">{who}</span>
                    {c.is_guest.then(|| view! { <span class="guest-tag">"guest"</span> })}
                    <span class="sep">"·"</span>
                    <span class="muted">{format::relative(c.created_at, now_ms)}</span>
                    {c.can_delete.then(|| view! {
                        <button
                            class="icon-btn sm comment-del"
                            title="Delete comment"
                            aria-label="Delete comment"
                            on:click=move |_| {
                                pending_delete.set(Some(id.get_value()));
                                delete_open.set(true);
                            }
                        >
                            <Icon name="trash" size=14/>
                        </button>
                    })}
                </div>
                <p class="comment-body">
                    {c.timestamp_ms.map(|at| view! {
                        <button class="ts-chip" title="Jump to this moment" on:click=move |_| seek(at)>{stamp(at)}</button>
                    })}
                    {c.body.clone()}
                </p>
            </div>
        </li>
    }
}
