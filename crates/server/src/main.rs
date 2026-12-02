#![recursion_limit = "512"]
//! Gigaleads Share server: one binary serving the team app, public share pages and video files,
//! told apart by hostname (see `site.rs`).

mod api;
mod auth;
mod site;

use axum::{routing::get, Router};
use leptos::prelude::*;
use leptos_axum::{generate_route_list, LeptosRoutes};
use reel_app::{shell, state::AppState, App};
use reel_core::{Config, Ctx};
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tower_http=info".into()))
        .init();

    let conf = get_configuration(None)?;
    let leptos_options = conf.leptos_options;
    let addr = leptos_options.site_addr;

    let config = Config::from_env()?;
    tracing::info!(
        app = %config.app_origin, watch = %config.watch_origin, media = %config.media_origin,
        data = %config.data_dir.display(), auth = ?config.auth_mode, "starting Gigaleads Share"
    );
    let ctx = Ctx::init(config).await?;
    reel_core::jobs::start(ctx.clone()).await?;

    let state = AppState { leptos_options: leptos_options.clone(), ctx };
    let routes = generate_route_list(App);

    let app = Router::new()
        .merge(api::routes(&state))
        .merge(auth::routes())
        .route("/healthz", get(api::health))
        .leptos_routes_with_context(&state, routes, || (), {
            let options = leptos_options.clone();
            move || shell(options.clone())
        })
        .fallback(leptos_axum::file_and_error_handler::<AppState, _>(shell))
        .layer(axum::middleware::from_fn_with_state(state.clone(), site::guard))
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on http://{addr}");
    axum::serve(listener, app.into_make_service()).with_graceful_shutdown(shutdown()).await?;
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}
