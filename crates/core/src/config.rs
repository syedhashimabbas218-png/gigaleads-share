use std::path::PathBuf;

/// How team members are identified on the app host.
#[derive(Clone, Debug)]
pub enum AuthMode {
    /// Local development: every request on the app host is this user.
    Dev { email: String },
    /// Production: Cloudflare Access in front of the app host. We verify the
    /// `Cf-Access-Jwt-Assertion` header ourselves instead of trusting the network.
    CloudflareAccess { team_domain: String, audience: String },
    /// Production without a proxy: "Sign in with Google", limited to ALLOWED_EMAIL_DOMAINS
    /// (checked against the Google Workspace `hd` claim).
    Google(GoogleConfig),
}

#[derive(Clone, Debug)]
pub struct GoogleConfig {
    pub client_id: String,
    pub client_secret: String,
    /// Overridable for tests; defaults are Google's real endpoints.
    pub auth_url: String,
    pub token_url: String,
    pub jwks_url: String,
    pub issuers: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub data_dir: PathBuf,
    /// Team app, behind Cloudflare Access. e.g. https://loom.example.com
    pub app_origin: String,
    /// Public share pages. e.g. https://watch.example.com
    pub watch_origin: String,
    /// Video files, served straight from the VPS (not proxied by Cloudflare). e.g. https://media.example.com
    pub media_origin: String,
    pub auth_mode: AuthMode,
    /// Optional extra check on top of Access: only these email domains may use the app.
    pub allowed_email_domains: Vec<String>,
    pub media_signing_key: Option<String>,
    pub media_url_ttl_secs: i64,
    pub ffmpeg_bin: String,
    pub ffprobe_bin: String,
    pub max_chunk_bytes: usize,
    /// x264 preset for the background "shrink" transcode.
    pub transcode_preset: String,
    pub transcode_crf: u32,
    /// Optional Google Chat (or Slack-compatible) incoming webhook for ops alerts like "disk 80% full".
    pub alert_webhook_url: Option<String>,
    pub ai: AiConfig,
}

/// AI overview settings. Transcription needs the Cloudflare pair; the summary needs Anthropic.
#[derive(Clone, Debug, Default)]
pub struct AiConfig {
    /// auto | deepgram | workers-ai. Auto picks Deepgram when its key is set, else Workers AI.
    pub transcribe_provider: String,
    pub deepgram_api_key: Option<String>,
    /// Override for tests; default https://api.deepgram.com
    pub deepgram_base_url: String,
    pub deepgram_model: String,
    /// e.g. "nl", "en" or "multi" (mixed languages). Unset: detect the language per video.
    pub deepgram_language: Option<String>,
    pub cf_account_id: Option<String>,
    pub cf_api_token: Option<String>,
    pub whisper_model: String,
    /// Override for tests; default https://api.cloudflare.com/client/v4
    pub workers_ai_base_url: String,
    pub anthropic_api_key: Option<String>,
    /// Override for tests; default https://api.anthropic.com
    pub anthropic_base_url: String,
    pub summary_model: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transcriber {
    Deepgram,
    WorkersAi,
}

impl AiConfig {
    pub fn transcriber(&self) -> Option<Transcriber> {
        let deepgram = self.deepgram_api_key.is_some().then_some(Transcriber::Deepgram);
        let workers = (self.cf_account_id.is_some() && self.cf_api_token.is_some()).then_some(Transcriber::WorkersAi);
        match self.transcribe_provider.as_str() {
            "deepgram" => deepgram,
            "workers-ai" => workers,
            _ => deepgram.or(workers),
        }
    }
    pub fn can_transcribe(&self) -> bool {
        self.transcriber().is_some()
    }
    pub fn can_summarize(&self) -> bool {
        self.anthropic_api_key.is_some()
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let auth_mode = match var("AUTH_MODE").as_deref().unwrap_or("dev") {
            "dev" => AuthMode::Dev { email: var("DEV_USER_EMAIL").unwrap_or_else(|| "dev@example.com".into()) },
            "cloudflare-access" => AuthMode::CloudflareAccess {
                team_domain: var("CF_ACCESS_TEAM_DOMAIN")
                    .ok_or_else(|| anyhow::anyhow!("CF_ACCESS_TEAM_DOMAIN is required when AUTH_MODE=cloudflare-access"))?
                    .trim_start_matches("https://")
                    .trim_end_matches('/')
                    .to_string(),
                audience: var("CF_ACCESS_AUD")
                    .ok_or_else(|| anyhow::anyhow!("CF_ACCESS_AUD is required when AUTH_MODE=cloudflare-access"))?,
            },
            "google" => AuthMode::Google(GoogleConfig {
                client_id: var("GOOGLE_CLIENT_ID").ok_or_else(|| anyhow::anyhow!("GOOGLE_CLIENT_ID is required when AUTH_MODE=google"))?,
                client_secret: var("GOOGLE_CLIENT_SECRET")
                    .ok_or_else(|| anyhow::anyhow!("GOOGLE_CLIENT_SECRET is required when AUTH_MODE=google"))?,
                auth_url: var("GOOGLE_AUTH_URL").unwrap_or_else(|| "https://accounts.google.com/o/oauth2/v2/auth".into()),
                token_url: var("GOOGLE_TOKEN_URL").unwrap_or_else(|| "https://oauth2.googleapis.com/token".into()),
                jwks_url: var("GOOGLE_JWKS_URL").unwrap_or_else(|| "https://www.googleapis.com/oauth2/v3/certs".into()),
                issuers: match var("GOOGLE_ISSUER") {
                    Some(i) => vec![i],
                    None => vec!["https://accounts.google.com".into(), "accounts.google.com".into()],
                },
            }),
            other => anyhow::bail!("unknown AUTH_MODE {other:?} (use dev, google or cloudflare-access)"),
        };
        let allowed_email_domains: Vec<String> = var("ALLOWED_EMAIL_DOMAINS")
            .map(|v| v.split(',').map(|d| d.trim().trim_start_matches('@').to_lowercase()).filter(|d| !d.is_empty()).collect())
            .unwrap_or_default();
        if matches!(auth_mode, AuthMode::Google(_)) && allowed_email_domains.is_empty() {
            // Without this, any Google account could sign in if the OAuth app weren't "Internal".
            anyhow::bail!("ALLOWED_EMAIL_DOMAINS is required when AUTH_MODE=google (e.g. gigaleads.nl)");
        }
        Ok(Self {
            data_dir: PathBuf::from(var("DATA_DIR").unwrap_or_else(|| "./data".into())),
            app_origin: trim_origin(var("APP_ORIGIN").unwrap_or_else(|| "http://app.localhost:3000".into())),
            watch_origin: trim_origin(var("WATCH_ORIGIN").unwrap_or_else(|| "http://watch.localhost:3000".into())),
            media_origin: trim_origin(var("MEDIA_ORIGIN").unwrap_or_else(|| "http://media.localhost:3000".into())),
            auth_mode,
            allowed_email_domains,
            media_signing_key: var("MEDIA_SIGNING_KEY"),
            media_url_ttl_secs: var("MEDIA_URL_TTL_SECS").and_then(|v| v.parse().ok()).unwrap_or(6 * 3600),
            ffmpeg_bin: var("FFMPEG_BIN").unwrap_or_else(|| "ffmpeg".into()),
            ffprobe_bin: var("FFPROBE_BIN").unwrap_or_else(|| "ffprobe".into()),
            max_chunk_bytes: var("MAX_CHUNK_BYTES").and_then(|v| v.parse().ok()).unwrap_or(64 * 1024 * 1024),
            transcode_preset: var("TRANSCODE_PRESET").unwrap_or_else(|| "veryfast".into()),
            transcode_crf: var("TRANSCODE_CRF").and_then(|v| v.parse().ok()).unwrap_or(28),
            alert_webhook_url: var("ALERT_WEBHOOK_URL"),
            ai: AiConfig {
                transcribe_provider: var("TRANSCRIBE_PROVIDER").unwrap_or_else(|| "auto".into()).to_lowercase(),
                deepgram_api_key: var("DEEPGRAM_API_KEY"),
                deepgram_base_url: trim_origin(var("DEEPGRAM_BASE_URL").unwrap_or_else(|| "https://api.deepgram.com".into())),
                deepgram_model: var("DEEPGRAM_MODEL").unwrap_or_else(|| "nova-3".into()),
                deepgram_language: var("DEEPGRAM_LANGUAGE"),
                cf_account_id: var("CF_ACCOUNT_ID"),
                cf_api_token: var("CF_API_TOKEN"),
                whisper_model: var("WHISPER_MODEL").unwrap_or_else(|| "@cf/openai/whisper-large-v3-turbo".into()),
                workers_ai_base_url: trim_origin(
                    var("WORKERS_AI_BASE_URL").unwrap_or_else(|| "https://api.cloudflare.com/client/v4".into()),
                ),
                anthropic_api_key: var("ANTHROPIC_API_KEY"),
                anthropic_base_url: trim_origin(var("ANTHROPIC_BASE_URL").unwrap_or_else(|| "https://api.anthropic.com".into())),
                summary_model: var("AI_SUMMARY_MODEL").unwrap_or_else(|| "claude-haiku-5-5".into()),
            },
        })
    }

    /// One hostname for everything (team app, share pages, video files), routed by path.
    pub fn single_host(&self) -> bool {
        let app = Self::host_of(&self.app_origin);
        app == Self::host_of(&self.watch_origin) && app == Self::host_of(&self.media_origin)
    }

    pub fn is_https(&self) -> bool {
        self.app_origin.starts_with("https://")
    }

    /// Host[:port] part of an origin, lowercased. Used to route requests by Host header.
    pub fn host_of(origin: &str) -> String {
        origin.split("://").nth(1).unwrap_or(origin).trim_end_matches('/').to_lowercase()
    }
}

fn trim_origin(s: String) -> String {
    s.trim().trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_transcriber() {
        let mut c = AiConfig { transcribe_provider: "auto".into(), ..Default::default() };
        assert_eq!(c.transcriber(), None);
        c.cf_account_id = Some("a".into());
        c.cf_api_token = Some("t".into());
        assert_eq!(c.transcriber(), Some(Transcriber::WorkersAi));
        c.deepgram_api_key = Some("k".into());
        assert_eq!(c.transcriber(), Some(Transcriber::Deepgram), "auto prefers Deepgram");
        c.transcribe_provider = "workers-ai".into();
        assert_eq!(c.transcriber(), Some(Transcriber::WorkersAi));
    }

    #[test]
    fn host_of_strips_scheme() {
        assert_eq!(Config::host_of("https://Loom.Example.com/"), "loom.example.com");
        assert_eq!(Config::host_of("http://app.localhost:3000"), "app.localhost:3000");
    }
}
