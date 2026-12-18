//! Server-side core of Gigaleads Share: configuration, database, storage, signed media links,
//! authentication and the FFmpeg job runner. Nothing in here is compiled to WebAssembly.

pub mod ai;
pub mod auth;
pub mod config;
pub mod denoise;
pub mod edits;
pub mod db;
pub mod google;
pub mod ids;
pub mod jobs;
pub mod media;
pub mod models;
pub mod sessions;
pub mod signing;
pub mod storage;

use std::sync::Arc;

pub use auth::{Authenticator, CurrentUser};
pub use config::Config;
pub use jobs::JobQueue;
pub use signing::Signer;
pub use storage::Storage;

/// Everything request handlers and background jobs need. Cheap to clone.
#[derive(Clone)]
pub struct Ctx {
    pub config: Arc<Config>,
    pub db: sqlx::SqlitePool,
    pub storage: Storage,
    pub signer: Arc<Signer>,
    pub auth: Arc<Authenticator>,
    /// Set when AUTH_MODE=google.
    pub google: Option<Arc<google::GoogleAuth>>,
    pub jobs: JobQueue,
}

impl Ctx {
    pub async fn init(config: Config) -> anyhow::Result<Self> {
        let storage = Storage::new(&config.data_dir);
        storage.ensure_layout().await?;
        let db = db::connect(&config.data_dir.join("reel.sqlite")).await?;
        let signer = Signer::load_or_create(config.media_signing_key.as_deref(), &storage.secrets_dir()).await?;
        let auth = Authenticator::from_config(&config)?;
        let google = match &config.auth_mode {
            config::AuthMode::Google(g) => {
                Some(Arc::new(google::GoogleAuth::new(g.clone(), &config.app_origin, config.allowed_email_domains.clone())))
            }
            _ => None,
        };
        Ok(Self {
            google,
            config: Arc::new(config),
            db,
            storage,
            signer: Arc::new(signer),
            auth: Arc::new(auth),
            jobs: JobQueue::new(),
        })
    }

    /// Absolute, signed URL for a file belonging to a video, served from the media host.
    pub fn media_url(&self, video_id: &str, file: &str) -> String {
        self.signer.signed_url(&self.config.media_origin, video_id, file, self.config.media_url_ttl_secs, now_secs())
    }

    pub fn team_url(&self, video_id: &str) -> String {
        format!("{}/v/{}", self.config.app_origin, video_id)
    }

    pub fn public_url(&self, share_token: &str) -> String {
        format!("{}/s/{}", self.config.watch_origin, share_token)
    }
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_secs() -> i64 {
    now_millis() / 1000
}
