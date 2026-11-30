//! Signed, expiring media URLs: `/m/{video_id}/{file}?exp={unix}&sig={base64url(hmac)}`.
//! The media host serves a file only if the signature matches and hasn't expired.

use std::path::Path;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub struct Signer {
    key: Vec<u8>,
}

impl Signer {
    pub fn new(key: Vec<u8>) -> Self {
        assert!(key.len() >= 32, "media signing key must be at least 32 bytes");
        Self { key }
    }

    /// Uses `MEDIA_SIGNING_KEY` (base64) if set, otherwise a random key persisted in the data dir.
    pub async fn load_or_create(configured: Option<&str>, secrets_dir: &Path) -> anyhow::Result<Self> {
        if let Some(b64) = configured {
            let key = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .or_else(|_| URL_SAFE_NO_PAD.decode(b64.trim()))
                .map_err(|e| anyhow::anyhow!("MEDIA_SIGNING_KEY is not valid base64: {e}"))?;
            anyhow::ensure!(key.len() >= 32, "MEDIA_SIGNING_KEY must decode to at least 32 bytes");
            return Ok(Self::new(key));
        }
        let path = secrets_dir.join("media-signing.key");
        match tokio::fs::read(&path).await {
            Ok(key) if key.len() >= 32 => Ok(Self::new(key)),
            _ => {
                let key: Vec<u8> = (0..32).map(|_| rand::random::<u8>()).collect();
                tokio::fs::create_dir_all(secrets_dir).await?;
                tokio::fs::write(&path, &key).await?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
                }
                Ok(Self::new(key))
            }
        }
    }

    fn mac(&self, path: &str, exp: i64) -> HmacSha256 {
        let mut mac = HmacSha256::new_from_slice(&self.key).expect("hmac accepts any key length");
        mac.update(path.as_bytes());
        mac.update(b"\n");
        mac.update(exp.to_string().as_bytes());
        mac
    }

    pub fn sign(&self, path: &str, exp: i64) -> String {
        URL_SAFE_NO_PAD.encode(self.mac(path, exp).finalize().into_bytes())
    }

    /// Constant-time verification.
    pub fn verify(&self, path: &str, exp: i64, sig: &str, now_secs: i64) -> bool {
        if exp < now_secs {
            return false;
        }
        let Ok(sig) = URL_SAFE_NO_PAD.decode(sig) else { return false };
        self.mac(path, exp).verify_slice(&sig).is_ok()
    }

    /// Expiry is rounded up to the next full hour so the same URL is reused for a while
    /// (lets browsers cache the video and thumbnails).
    pub fn signed_url(&self, media_origin: &str, video_id: &str, file: &str, ttl_secs: i64, now_secs: i64) -> String {
        let exp = ((now_secs + ttl_secs) / 3600 + 1) * 3600;
        let path = media_path(video_id, file);
        format!("{media_origin}{path}?exp={exp}&sig={}", self.sign(&path, exp))
    }
}

pub fn media_path(video_id: &str, file: &str) -> String {
    format!("/m/{video_id}/{file}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signer() -> Signer {
        Signer::new(vec![7u8; 32])
    }

    #[test]
    fn round_trip() {
        let s = signer();
        let url = s.signed_url("https://media.example.com", "abcdefABCDEF", "video.mp4", 3600, 1_000_000);
        let q = url.split('?').nth(1).unwrap();
        let mut exp = 0;
        let mut sig = String::new();
        for kv in q.split('&') {
            let (k, v) = kv.split_once('=').unwrap();
            match k {
                "exp" => exp = v.parse().unwrap(),
                "sig" => sig = v.to_string(),
                _ => {}
            }
        }
        assert!(exp >= 1_000_000 + 3600);
        assert!(s.verify("/m/abcdefABCDEF/video.mp4", exp, &sig, 1_000_000));
    }

    #[test]
    fn rejects_tampering_and_expiry() {
        let s = signer();
        let sig = s.sign("/m/abcdefABCDEF/video.mp4", 5000);
        assert!(!s.verify("/m/abcdefABCDEF/raw.webm", 5000, &sig, 0), "different file");
        assert!(!s.verify("/m/abcdefABCDEF/video.mp4", 5001, &sig, 0), "different expiry");
        assert!(!s.verify("/m/abcdefABCDEF/video.mp4", 5000, &sig, 5001), "expired");
        assert!(!s.verify("/m/abcdefABCDEF/video.mp4", 5000, "not-base64!", 0));
        assert!(!Signer::new(vec![8u8; 32]).verify("/m/abcdefABCDEF/video.mp4", 5000, &sig, 0), "other key");
    }
}
