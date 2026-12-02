//! Team app layout: sidebar navigation + main content.

use leptos::prelude::*;
use leptos_router::hooks::{use_location, use_query_map};

use crate::{
    api,
    ui::{Avatar, Icon, Logo},
};

#[component]
pub fn AppShell(children: Children) -> impl IntoView {
    let me = Resource::new(|| (), |_| api::me());
    let location = use_location();
    let query = use_query_map();
    let on_library = move |view: &'static str| {
        location.pathname.get() == "/" && query.read().get("view").unwrap_or_default() == view
    };

    view! {
        <div class="shell">
            <aside class="sidebar">
                <a class="sidebar-brand" href="/"><Logo/></a>
                <a class="btn primary new-video" href="/record">
                    <Icon name="plus" size=16/>
                    <span class="nav-label">"New video"</span>
                </a>
                <nav class="side-nav" aria-label="Main">
                    <a href="/" class:active=move || on_library("")>
                        <Icon name="home"/><span class="nav-label">"Library"</span>
                    </a>
                    <a href="/?view=mine" class:active=move || on_library("mine")>
                        <Icon name="user"/><span class="nav-label">"My videos"</span>
                    </a>
                    <a href="/?view=public" class:active=move || on_library("public")>
                        <Icon name="globe"/><span class="nav-label">"Shared publicly"</span>
                    </a>
                </nav>
                <div class="sidebar-foot">
                    <Suspense fallback=|| ()>
                        {move || Suspend::new(async move {
                            me.await.ok().map(|m| view! {
                                <div class="me-card">
                                    <Avatar name=m.name.clone() size=32/>
                                    <div class="me-text">
                                        <div class="me-name">{m.name}</div>
                                        <div class="me-email">{m.email}</div>
                                    </div>
                                    <a class="icon-btn sm signout" href="/auth/logout" rel="external" title="Sign out" aria-label="Sign out">
                                        <Icon name="logout" size=16/>
                                    </a>
                                </div>
                            })
                        })}
                    </Suspense>
                </div>
            </aside>
            <div class="main">{children()}</div>
        </div>
    }
}
