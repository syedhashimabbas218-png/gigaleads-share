//! Team app layout: top bar (navigation, search, record, account) and, on phones, a bottom bar.

use leptos::{html, prelude::*};
use leptos_router::{
    hooks::{use_location, use_navigate, use_query_map},
    NavigateOptions,
};

use crate::{
    api,
    ui::{Avatar, Icon, Logo},
};

/// Typing somewhere a "/" would be text, not the search shortcut.
pub(super) fn typing_in_field() -> bool {
    document()
        .active_element()
        .map(|el| {
            let tag = el.tag_name().to_ascii_lowercase();
            matches!(tag.as_str(), "input" | "textarea" | "select") || el.get_attribute("contenteditable").is_some()
        })
        .unwrap_or(false)
}

fn home_url(view: &str, q: &str) -> String {
    let mut parts = Vec::new();
    if !view.is_empty() {
        parts.push(format!("view={}", urlencoding(view)));
    }
    if !q.is_empty() {
        parts.push(format!("q={}", urlencoding(q)));
    }
    if parts.is_empty() { "/".into() } else { format!("/?{}", parts.join("&")) }
}

fn urlencoding(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "%20".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[component]
pub fn AppShell(children: Children) -> impl IntoView {
    let me = Resource::new(|| (), |_| api::me());
    let location = use_location();
    let query = use_query_map();
    let navigate = use_navigate();
    let search_ref = NodeRef::<html::Input>::new();
    let account_open = RwSignal::new(false);

    let on_home = move || location.pathname.get() == "/";
    let view = move || query.read().get("view").unwrap_or_default();
    let active = move |v: &'static str| on_home() && view() == v;

    // "/" focuses search from anywhere.
    Effect::new(move |_| {
        let handle = window_event_listener(leptos::ev::keydown, move |ev| {
            if ev.key() == "/" && !ev.ctrl_key() && !ev.meta_key() && !typing_in_field() {
                if let Some(input) = search_ref.get_untracked() {
                    ev.prevent_default();
                    let _ = input.focus();
                    input.select();
                }
            }
        });
        on_cleanup(move || handle.remove());
    });

    let nav_search = {
        let navigate = navigate.clone();
        move |q: String, live: bool| {
            // On Home the results update as you type; elsewhere Enter takes you there.
            if live && location.pathname.get_untracked() != "/" {
                return;
            }
            let v = if location.pathname.get_untracked() == "/" { query.read_untracked().get("view").unwrap_or_default() } else { String::new() };
            navigate(&home_url(&v, q.trim()), NavigateOptions { replace: live, scroll: false, ..Default::default() });
        }
    };
    let on_input = {
        let nav_search = nav_search.clone();
        move |ev: leptos::ev::Event| nav_search(event_target_value(&ev), true)
    };
    let on_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if let Some(input) = search_ref.get_untracked() {
            nav_search(input.value(), false);
        }
    };

    view! {
        <div class="app">
            <header class="topbar">
                <div class="topbar-in">
                    <a class="brand" href="/" aria-label="Gigaleads Share home"><Logo/></a>
                    <nav class="topnav" aria-label="Main">
                        <a href="/" class:active=move || active("")>"Home"</a>
                        <a href="/?view=mine" class:active=move || active("mine")>"My videos"</a>
                        <a href="/?view=team" class:active=move || active("team")>"Team"</a>
                        <a href="/?view=public" class:active=move || active("public")>"Shared publicly"</a>
                    </nav>
                    <form class="topsearch" role="search" on:submit=on_submit>
                        <Icon name="search" size=18/>
                        <input
                            node_ref=search_ref
                            type="search"
                            name="q"
                            aria-label="Search videos"
                            placeholder="Search titles and what was said"
                            autocomplete="off"
                            prop:value=move || if on_home() { query.read().get("q").unwrap_or_default() } else { String::new() }
                            on:input=on_input
                        />
                        <kbd aria-hidden="true">"/"</kbd>
                    </form>
                    <a class="btn primary record-cta" href="/record"><span class="rec-glyph"></span>"Record"</a>
                    <div class="account">
                        <Suspense fallback=|| view! { <span class="account-btn"></span> }>
                            {move || Suspend::new(async move {
                                me.await.ok().map(|m| {
                                    let (name, email) = (m.name.clone(), m.email.clone());
                                    view! {
                                        <button
                                            class="account-btn"
                                            aria-label=format!("Your account: {}", m.name)
                                            aria-expanded=move || account_open.get().to_string()
                                            on:click=move |_| account_open.update(|o| *o = !*o)
                                        >
                                            <Avatar name=m.name.clone() size=34/>
                                        </button>
                                        <Show when=move || account_open.get()>
                                            <div class="menu-backdrop" on:click=move |_| account_open.set(false)></div>
                                            <div class="menu">
                                                <div class="account-card">
                                                    <Avatar name=name.clone() size=36/>
                                                    <div class="who"><div>{name.clone()}</div><div>{email.clone()}</div></div>
                                                </div>
                                                <a class="menu-item" href="/?view=mine"><Icon name="user" size=16/>"My videos"</a>
                                                <a class="menu-item signout" href="/auth/logout" rel="external"><Icon name="logout" size=16/>"Sign out"</a>
                                            </div>
                                        </Show>
                                    }
                                })
                            })}
                        </Suspense>
                    </div>
                </div>
            </header>
            <main class="main">{children()}</main>
            <nav class="bottomnav" aria-label="Main">
                <a href="/" class:active=move || active("")><Icon name="home" size=22/><span>"Home"</span></a>
                <a href="/?view=mine" class:active=move || active("mine")><Icon name="user" size=22/><span>"Mine"</span></a>
                <a href="/record" class="bn-rec" aria-label="Record"><span><span class="rec-glyph"></span></span><span>"Record"</span></a>
                <a href="/?view=team" class:active=move || active("team")><Icon name="users" size=22/><span>"Team"</span></a>
                <a href="/?view=public" class:active=move || active("public")><Icon name="globe" size=22/><span>"Public"</span></a>
            </nav>
        </div>
    }
}
