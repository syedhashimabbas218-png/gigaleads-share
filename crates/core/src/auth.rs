//! Who is making this request?
//!
//! Production: Cloudflare Access sits in front of the app host and adds a signed JWT in the
//! `Cf-Access-Jwt-Assertion` header. We verify it against the team's public keys rather than
//! trusting that requests came through Cloudflare, so a misconfigured route can't bypass login.
//! Development: a fixed user from `DEV_USER_EMAIL`.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::config::{AuthMode, Config};

pub const ACCESS_JWT_HEADER: &str = "cf-access-jwt-assertion";

/// The logged-in team member, attached to every request on the app host.
#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub id: String,
    pub email: String,
    pub name: String,
}

/// A team member who is signed in while on a public share page (Google sign-in on a single host).
/// Only used to say who watched or reacted; it grants no access.
#[derive(Clone, Debug)]
pub struct SignedInViewer(pub CurrentUser);

#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub email: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("not signed in")]
    Missing,
    #[error("invalid login token: {0}")]
    Invalid(String),
    #[error("{0} is not allowed to use this app")]
    Forbidden(String),
    #[error("could not fetch Cloudflare Access keys: {0}")]
    Keys(String),
}

pub struct Authenticator {
    mode: Mode,
    allowed_domains: Vec<String>,
}

enum Mode {
    Dev(String),
    Access(AccessVerifier),
    /// Identity comes from a session cookie (see `google` and `sessions`), not from `identify`.
    Google,
}

impl Authenticator {
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        let mode = match &config.auth_mode {
            AuthMode::Dev { email } => Mode::Dev(email.clone()),
            AuthMode::CloudflareAccess { team_domain, audience } => {
                Mode::Access(AccessVerifier::new(team_domain.clone(), audience.clone()))
            }
            AuthMode::Google(_) => Mode::Google,
        };
        Ok(Self { mode, allowed_domains: config.allowed_email_domains.clone() })
    }

    pub fn is_dev(&self) -> bool {
        matches!(self.mode, Mode::Dev(_))
    }

    pub fn is_google(&self) -> bool {
        matches!(self.mode, Mode::Google)
    }

    /// Is this email's domain allowed? (Empty list = any.)
    pub fn domain_allowed(&self, email: &str) -> bool {
        let domain = email.rsplit('@').next().unwrap_or_default().to_lowercase();
        self.allowed_domains.is_empty() || self.allowed_domains.contains(&domain)
    }

    /// `access_jwt` is the value of the `Cf-Access-Jwt-Assertion` header, if any.
    pub async fn identify(&self, access_jwt: Option<&str>) -> Result<Identity, AuthError> {
        let identity = match &self.mode {
            Mode::Dev(email) => Identity { email: email.clone() },
            Mode::Access(v) => v.verify(access_jwt.ok_or(AuthError::Missing)?).await?,
            Mode::Google => return Err(AuthError::Missing),
        };
        self.check_domain(identity)
    }

    fn check_domain(&self, identity: Identity) -> Result<Identity, AuthError> {
        if self.allowed_domains.is_empty() {
            return Ok(identity);
        }
        let domain = identity.email.rsplit('@').next().unwrap_or_default().to_lowercase();
        if self.allowed_domains.contains(&domain) {
            Ok(identity)
        } else {
            Err(AuthError::Forbidden(identity.email))
        }
    }
}

#[derive(Debug, Deserialize)]
struct AccessClaims {
    email: Option<String>,
}

pub struct AccessVerifier {
    team_domain: String,
    audience: String,
    http: reqwest::Client,
    cache: RwLock<KeyCache>,
}

#[derive(Default)]
struct KeyCache {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
    /// Test-only: keys are fixed, never fetched.
    pinned: bool,
}

const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

impl AccessVerifier {
    pub fn new(team_domain: String, audience: String) -> Self {
        Self {
            team_domain,
            audience,
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build().expect("reqwest client"),
            cache: RwLock::new(KeyCache::default()),
        }
    }

    /// Verifier with fixed keys (for tests).
    pub fn with_keys(team_domain: String, audience: String, keys: HashMap<String, DecodingKey>) -> Self {
        let v = Self::new(team_domain, audience);
        *v.cache.try_write().expect("fresh lock") = KeyCache { keys, fetched_at: Some(Instant::now()), pinned: true };
        v
    }

    fn certs_url(&self) -> String {
        format!("https://{}/cdn-cgi/access/certs", self.team_domain)
    }

    async fn key(&self, kid: &str) -> Result<DecodingKey, AuthError> {
        {
            let cache = self.cache.read().await;
            if let Some(k) = cache.keys.get(kid) {
                return Ok(k.clone());
            }
            // Unknown key id: Cloudflare may have rotated keys. Refresh, but not too often.
            let recently = cache.fetched_at.is_some_and(|t| t.elapsed() < MIN_REFRESH_INTERVAL);
            if cache.pinned || recently {
                return Err(AuthError::Invalid(format!("unknown signing key {kid}")));
            }
        }
        let mut cache = self.cache.write().await;
        let set: JwkSet = self
            .http
            .get(self.certs_url())
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| AuthError::Keys(e.to_string()))?
            .json()
            .await
            .map_err(|e| AuthError::Keys(e.to_string()))?;
        cache.keys = set
            .keys
            .iter()
            .filter_map(|jwk| Some((jwk.common.key_id.clone()?, DecodingKey::from_jwk(jwk).ok()?)))
            .collect();
        cache.fetched_at = Some(Instant::now());
        cache.keys.get(kid).cloned().ok_or_else(|| AuthError::Invalid(format!("unknown signing key {kid}")))
    }

    pub async fn verify(&self, token: &str) -> Result<Identity, AuthError> {
        let header = decode_header(token).map_err(|e| AuthError::Invalid(e.to_string()))?;
        if header.alg != Algorithm::RS256 {
            return Err(AuthError::Invalid(format!("unexpected algorithm {:?}", header.alg)));
        }
        let kid = header.kid.ok_or_else(|| AuthError::Invalid("token has no key id".into()))?;
        let key = self.key(&kid).await?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[&self.audience]);
        validation.set_issuer(&[format!("https://{}", self.team_domain)]);
        validation.leeway = 30;
        let data = decode::<AccessClaims>(token, &key, &validation).map_err(|e| AuthError::Invalid(e.to_string()))?;
        let email = data
            .claims
            .email
            .filter(|e| e.contains('@'))
            .ok_or_else(|| AuthError::Invalid("token has no email (service tokens can't use the app)".into()))?;
        Ok(Identity { email: email.to_lowercase() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::json;

    const TEAM: &str = "acme.cloudflareaccess.com";
    const AUD: &str = "aud-tag-123";
    const PRIV: &str = include_str!("../testdata/access-test-key.pem");
    const PUB: &str = include_str!("../testdata/access-test-key.pub.pem");
    const OTHER_PRIV: &str = include_str!("../testdata/other-key.pem");

    fn verifier() -> AccessVerifier {
        let keys = HashMap::from([("k1".to_string(), DecodingKey::from_rsa_pem(PUB.as_bytes()).unwrap())]);
        AccessVerifier::with_keys(TEAM.into(), AUD.into(), keys)
    }

    fn token(claims: serde_json::Value, kid: &str, key_pem: &str) -> String {
        let mut h = Header::new(Algorithm::RS256);
        h.kid = Some(kid.into());
        encode(&h, &claims, &EncodingKey::from_rsa_pem(key_pem.as_bytes()).unwrap()).unwrap()
    }

    fn claims(aud: &str, iss: &str, exp_offset: i64, email: Option<&str>) -> serde_json::Value {
        let now = crate::now_secs();
        let mut c = json!({ "aud": [aud], "iss": iss, "exp": now + exp_offset, "iat": now, "sub": "user-1" });
        if let Some(e) = email {
            c["email"] = json!(e);
        }
        c
    }

    #[tokio::test]
    async fn accepts_valid_token() {
        let t = token(claims(AUD, &format!("https://{TEAM}"), 600, Some("Jane@Acme.com")), "k1", PRIV);
        assert_eq!(verifier().verify(&t).await.unwrap(), Identity { email: "jane@acme.com".into() });
    }

    #[tokio::test]
    async fn rejects_bad_tokens() {
        let v = verifier();
        let iss = format!("https://{TEAM}");
        let cases = [
            ("wrong audience", token(claims("other-app", &iss, 600, Some("a@acme.com")), "k1", PRIV)),
            ("wrong issuer", token(claims(AUD, "https://evil.cloudflareaccess.com", 600, Some("a@acme.com")), "k1", PRIV)),
            ("expired", token(claims(AUD, &iss, -600, Some("a@acme.com")), "k1", PRIV)),
            ("no email", token(claims(AUD, &iss, 600, None), "k1", PRIV)),
            ("signed by another key", token(claims(AUD, &iss, 600, Some("a@acme.com")), "k1", OTHER_PRIV)),
            ("unknown kid", token(claims(AUD, &iss, 600, Some("a@acme.com")), "k9", PRIV)),
            ("garbage", "not.a.jwt".to_string()),
        ];
        for (name, t) in cases {
            assert!(v.verify(&t).await.is_err(), "{name} should be rejected");
        }
    }

    #[tokio::test]
    async fn enforces_email_domains() {
        let auth = Authenticator { mode: Mode::Dev("sam@contractor.io".into()), allowed_domains: vec!["acme.com".into()] };
        assert!(matches!(auth.identify(None).await, Err(AuthError::Forbidden(_))));
        let auth = Authenticator { mode: Mode::Dev("sam@acme.com".into()), allowed_domains: vec!["acme.com".into()] };
        assert!(auth.identify(None).await.is_ok());
    }

    #[tokio::test]
    async fn access_mode_requires_header() {
        let auth = Authenticator { mode: Mode::Access(verifier()), allowed_domains: vec![] };
        assert!(matches!(auth.identify(None).await, Err(AuthError::Missing)));
    }
}
