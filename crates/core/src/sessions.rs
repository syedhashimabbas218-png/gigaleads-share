//! Login sessions: a random token in an HttpOnly cookie; the database stores only its SHA-256.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::{models::User, now_millis};

pub const COOKIE: &str = "gls_session";
/// Sessions last 30 days and are extended while used.
pub const LIFETIME_MS: i64 = 30 * 24 * 3600 * 1000;
const TOUCH_AFTER_MS: i64 = 3600 * 1000;

fn hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

/// Creates a session and returns the cookie value.
pub async fn create(db: &SqlitePool, user_id: &str) -> sqlx::Result<String> {
    let token = URL_SAFE_NO_PAD.encode((0..32).map(|_| rand::random::<u8>()).collect::<Vec<u8>>());
    let now = now_millis();
    sqlx::query("INSERT INTO sessions (token_hash, user_id, created_at, expires_at, last_seen_at) VALUES (?, ?, ?, ?, ?)")
        .bind(hash(&token))
        .bind(user_id)
        .bind(now)
        .bind(now + LIFETIME_MS)
        .bind(now)
        .execute(db)
        .await?;
    Ok(token)
}

/// The signed-in user for a cookie value, if the session is valid. Extends active sessions.
pub async fn user_for(db: &SqlitePool, token: &str) -> sqlx::Result<Option<User>> {
    if token.len() < 20 || token.len() > 100 {
        return Ok(None);
    }
    let h = hash(token);
    let now = now_millis();
    let row: Option<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT u.id, u.email, u.name, u.created_at, s.last_seen_at FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = ? AND s.expires_at > ?",
    )
    .bind(&h)
    .bind(now)
    .fetch_optional(db)
    .await?;
    let Some((id, email, name, created_at, last_seen)) = row else { return Ok(None) };
    if now - last_seen > TOUCH_AFTER_MS {
        sqlx::query("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE token_hash = ?")
            .bind(now)
            .bind(now + LIFETIME_MS)
            .bind(&h)
            .execute(db)
            .await?;
    }
    Ok(Some(User { id, email, name, created_at }))
}

pub async fn delete(db: &SqlitePool, token: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?").bind(hash(token)).execute(db).await.map(|_| ())
}

pub async fn purge_expired(db: &SqlitePool) -> sqlx::Result<u64> {
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?").bind(now_millis()).execute(db).await.map(|r| r.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("t.sqlite")).await.unwrap();
        let u = crate::models::upsert_user(&db, "sam@gigaleads.nl", Some("Sam Jansen")).await.unwrap();
        let token = create(&db, &u.id).await.unwrap();
        assert_eq!(user_for(&db, &token).await.unwrap().map(|x| x.email).as_deref(), Some("sam@gigaleads.nl"));
        assert!(user_for(&db, "not-a-real-session-token-xyz").await.unwrap().is_none());
        // Only the hash is stored.
        let stored: String = sqlx::query_scalar("SELECT token_hash FROM sessions").fetch_one(&db).await.unwrap();
        assert_ne!(stored, token);
        delete(&db, &token).await.unwrap();
        assert!(user_for(&db, &token).await.unwrap().is_none());
        // Expired sessions don't work and get purged.
        let t2 = create(&db, &u.id).await.unwrap();
        sqlx::query("UPDATE sessions SET expires_at = 0").execute(&db).await.unwrap();
        assert!(user_for(&db, &t2).await.unwrap().is_none());
        assert_eq!(purge_expired(&db).await.unwrap(), 1);
    }
}
