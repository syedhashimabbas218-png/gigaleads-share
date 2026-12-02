//! "Sign in with Google" (OpenID Connect, authorization-code flow), limited to Google Workspace
//! domains. We verify the ID token ourselves: signature (Google's published keys), audience,
//! issuer, expiry, the one-time nonce, a verified email, and the Workspace `hd` claim.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::{auth::AuthError, config::GoogleConfig};

#[derive(Clone, Debug, PartialEq)]
pub struct GoogleIdentity {
    pub email: String,
    pub name: Option<String>,
}

pub struct GoogleAuth {
    cfg: GoogleConfig,
    redirect_uri: String,
    allowed_domains: Vec<String>,
    http: reqwest::Client,
    keys: RwLock<(HashMap<String, DecodingKey>, Option<Instant>, bool)>,
}

#[derive(Deserialize)]
struct Claims {
    email: Option<String>,
    #[serde(default)]
    email_verified: bool,
    hd: Option<String>,
    name: Option<String>,
    nonce: Option<String>,
}

const MIN_REFRESH: Duration = Duration::from_secs(30);

impl GoogleAuth {
    pub fn new(cfg: GoogleConfig, app_origin: &str, allowed_domains: Vec<String>) -> Self {
        Self {
            redirect_uri: format!("{}/auth/callback", app_origin.trim_end_matches('/')),
            cfg,
            allowed_domains,
            http: reqwest::Client::builder().timeout(Duration::from_secs(15)).build().expect("reqwest client"),
            keys: RwLock::new((HashMap::new(), None, false)),
        }
    }

    /// Fixed keys, for tests.
    pub fn with_keys(cfg: GoogleConfig, app_origin: &str, allowed_domains: Vec<String>, keys: HashMap<String, DecodingKey>) -> Self {
        let g = Self::new(cfg, app_origin, allowed_domains);
        *g.keys.try_write().expect("fresh lock") = (keys, Some(Instant::now()), true);
        g
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Where to send the browser. `hd` pre-selects the Workspace account on Google's screen.
    pub fn authorize_url(&self, state: &str, nonce: &str) -> String {
        let mut params = vec![
            ("client_id", self.cfg.client_id.as_str()),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", "openid email profile"),
            ("state", state),
            ("nonce", nonce),
            ("prompt", "select_account"),
        ];
        if self.allowed_domains.len() == 1 {
            params.push(("hd", self.allowed_domains[0].as_str()));
        }
        reqwest::Url::parse_with_params(&self.cfg.auth_url, &params).map(|u| u.to_string()).unwrap_or_default()
    }

    /// Exchanges the authorization code for an ID token and verifies it.
    pub async fn finish(&self, code: &str, nonce: &str) -> Result<GoogleIdentity, AuthError> {
        #[derive(Deserialize)]
        struct TokenResponse {
            id_token: Option<String>,
            error: Option<String>,
            error_description: Option<String>,
        }
        let res = self
            .http
            .post(&self.cfg.token_url)
            .form(&[
                ("code", code),
                ("client_id", self.cfg.client_id.as_str()),
                ("client_secret", self.cfg.client_secret.as_str()),
                ("redirect_uri", self.redirect_uri.as_str()),
                ("grant_type", "authorization_code"),
            ])
            .send()
            .await
            .map_err(|e| AuthError::Keys(format!("Google token endpoint unreachable: {e}")))?;
        let body: TokenResponse = res.json().await.map_err(|e| AuthError::Invalid(format!("bad token response: {e}")))?;
        let Some(id_token) = body.id_token else {
            return Err(AuthError::Invalid(format!(
                "Google refused the sign-in: {} {}",
                body.error.unwrap_or_default(),
                body.error_description.unwrap_or_default()
            )));
        };
        self.verify(&id_token, nonce).await
    }

    async fn key(&self, kid: &str) -> Result<DecodingKey, AuthError> {
        {
            let k = self.keys.read().await;
            if let Some(key) = k.0.get(kid) {
                return Ok(key.clone());
            }
            if k.2 || k.1.is_some_and(|t| t.elapsed() < MIN_REFRESH) {
                return Err(AuthError::Invalid(format!("unknown signing key {kid}")));
            }
        }
        let mut k = self.keys.write().await;
        let set: JwkSet = self
            .http
            .get(&self.cfg.jwks_url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| AuthError::Keys(e.to_string()))?
            .json()
            .await
            .map_err(|e| AuthError::Keys(e.to_string()))?;
        k.0 = set.keys.iter().filter_map(|j| Some((j.common.key_id.clone()?, DecodingKey::from_jwk(j).ok()?))).collect();
        k.1 = Some(Instant::now());
        k.0.get(kid).cloned().ok_or_else(|| AuthError::Invalid(format!("unknown signing key {kid}")))
    }

    pub async fn verify(&self, id_token: &str, expected_nonce: &str) -> Result<GoogleIdentity, AuthError> {
        let header = decode_header(id_token).map_err(|e| AuthError::Invalid(e.to_string()))?;
        if header.alg != Algorithm::RS256 {
            return Err(AuthError::Invalid(format!("unexpected algorithm {:?}", header.alg)));
        }
        let key = self.key(&header.kid.ok_or_else(|| AuthError::Invalid("token has no key id".into()))?).await?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_audience(&[&self.cfg.client_id]);
        v.set_issuer(&self.cfg.issuers);
        v.leeway = 60;
        let c = decode::<Claims>(id_token, &key, &v).map_err(|e| AuthError::Invalid(e.to_string()))?.claims;
        if c.nonce.as_deref() != Some(expected_nonce) {
            return Err(AuthError::Invalid("sign-in expired or was started in another tab; try again".into()));
        }
        let email = c.email.filter(|e| e.contains('@')).ok_or_else(|| AuthError::Invalid("no email in token".into()))?.to_lowercase();
        if !c.email_verified {
            return Err(AuthError::Forbidden(email));
        }
        // Workspace accounts carry `hd`; personal Gmail accounts don't, whatever their address.
        let hd = c.hd.map(|h| h.to_lowercase());
        if !self.allowed_domains.is_empty() && !hd.as_ref().is_some_and(|h| self.allowed_domains.contains(h)) {
            return Err(AuthError::Forbidden(email));
        }
        Ok(GoogleIdentity { email, name: c.name.filter(|n| !n.trim().is_empty()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::json;

    const PRIV: &str = include_str!("../testdata/access-test-key.pem");
    const PUB: &str = include_str!("../testdata/access-test-key.pub.pem");
    const OTHER: &str = include_str!("../testdata/other-key.pem");

    fn cfg() -> GoogleConfig {
        GoogleConfig {
            client_id: "client-123".into(),
            client_secret: "secret".into(),
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            jwks_url: "https://www.googleapis.com/oauth2/v3/certs".into(),
            issuers: vec!["https://accounts.google.com".into(), "accounts.google.com".into()],
        }
    }

    fn auth() -> GoogleAuth {
        let keys = HashMap::from([("g1".to_string(), DecodingKey::from_rsa_pem(PUB.as_bytes()).unwrap())]);
        GoogleAuth::with_keys(cfg(), "https://share.gigaleads.nl", vec!["gigaleads.nl".into()], keys)
    }

    fn token(mut claims: serde_json::Value, key: &str) -> String {
        let now = crate::now_secs();
        let base = json!({ "iss": "https://accounts.google.com", "aud": "client-123", "sub": "1", "iat": now, "exp": now + 600,
            "email": "Sam@gigaleads.nl", "email_verified": true, "hd": "gigaleads.nl", "name": "Sam Jansen", "nonce": "n1" });
        let mut merged = base.as_object().unwrap().clone();
        for (k, v) in claims.as_object_mut().unwrap().iter() {
            if v.is_null() {
                merged.remove(k);
            } else {
                merged.insert(k.clone(), v.clone());
            }
        }
        let mut h = Header::new(Algorithm::RS256);
        h.kid = Some("g1".into());
        encode(&h, &merged, &EncodingKey::from_rsa_pem(key.as_bytes()).unwrap()).unwrap()
    }

    #[test]
    fn authorize_url_has_everything() {
        let u = auth().authorize_url("st", "no");
        for part in ["client_id=client-123", "redirect_uri=https%3A%2F%2Fshare.gigaleads.nl%2Fauth%2Fcallback", "response_type=code",
            "scope=openid+email+profile", "state=st", "nonce=no", "hd=gigaleads.nl"] {
            assert!(u.contains(part), "{part} missing in {u}");
        }
    }

    #[tokio::test]
    async fn accepts_workspace_account() {
        let id = auth().verify(&token(json!({}), PRIV), "n1").await.unwrap();
        assert_eq!(id, GoogleIdentity { email: "sam@gigaleads.nl".into(), name: Some("Sam Jansen".into()) });
    }

    #[tokio::test]
    async fn rejects_everything_else() {
        let a = auth();
        let cases = [
            ("other Workspace domain", token(json!({ "hd": "evil.com", "email": "x@evil.com" }), PRIV), "n1"),
            ("personal account (no hd)", token(json!({ "hd": null, "email": "sam@gigaleads.nl" }), PRIV), "n1"),
            ("unverified email", token(json!({ "email_verified": false }), PRIV), "n1"),
            ("wrong audience", token(json!({ "aud": "someone-else" }), PRIV), "n1"),
            ("wrong issuer", token(json!({ "iss": "https://evil.example" }), PRIV), "n1"),
            ("expired", token(json!({ "exp": crate::now_secs() - 3600 }), PRIV), "n1"),
            ("replayed (nonce mismatch)", token(json!({}), PRIV), "other"),
            ("forged signature", token(json!({}), OTHER), "n1"),
        ];
        for (name, t, nonce) in cases {
            assert!(a.verify(&t, nonce).await.is_err(), "{name} should be rejected");
        }
    }
}
