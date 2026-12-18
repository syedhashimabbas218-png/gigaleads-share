#![recursion_limit = "512"]
//! Gigaleads Share UI (Leptos). Compiled twice: natively with `ssr` for server rendering and server
//! functions, and to WebAssembly with `hydrate` for the browser.

pub mod api;
pub mod format;
pub mod pages;
pub mod recorder;
pub mod ui;
#[cfg(feature = "ssr")]
pub mod state;

use leptos::prelude::*;
use leptos_meta::{provide_meta_context, Link, Meta, MetaTags, Stylesheet, Title};
use leptos_router::{
    components::{Route, Router, Routes},
    path, SsrMode,
};

use pages::{edit::EditPage, library::LibraryPage, record::RecordPage, share::SharePage, video::VideoPage, NotFound};

/// The HTML document around the app. Used by the server for every page.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <link rel="preload" href="/assets/fonts/inter-latin-wght-normal.woff2" r#as="font" r#type="font/woff2" crossorigin=""/>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();
    ui::provide_toasts();
    view! {
        <Stylesheet id="leptos" href="/pkg/reel.css"/>
        <Link rel="icon" type_="image/svg+xml" href="/assets/favicon.svg"/>
        <Meta name="color-scheme" content="light dark"/>
        <Title formatter=|t: String| if t.is_empty() { "Gigaleads Share".to_string() } else { format!("{t} · Gigaleads Share") }/>
        <Router>
            <Routes fallback=|| view! { <NotFound/> }>
                <Route path=path!("/") view=LibraryPage/>
                <Route path=path!("/record") view=RecordPage/>
                <Route path=path!("/v/:id") view=VideoPage/>
                <Route path=path!("/v/:id/edit") view=EditPage/>
                // Rendered fully on the server so link previews (Open Graph tags) are in <head>.
                <Route path=path!("/s/:token") view=SharePage ssr=SsrMode::Async/>
            </Routes>
        </Router>
        <ui::ToastHost/>
    }
}
