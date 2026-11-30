use axum::extract::FromRef;
use leptos::prelude::LeptosOptions;

/// Axum router state. Leptos also provides it as context to server functions.
#[derive(Clone)]
pub struct AppState {
    pub leptos_options: LeptosOptions,
    pub ctx: reel_core::Ctx,
}

impl FromRef<AppState> for LeptosOptions {
    fn from_ref(state: &AppState) -> Self {
        state.leptos_options.clone()
    }
}
