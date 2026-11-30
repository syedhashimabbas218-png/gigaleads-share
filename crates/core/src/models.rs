//! Database rows and queries.

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

use crate::{ids, now_millis};

/// Database error type, re-exported so crates without a direct sqlx dependency can name it.
pub type DbError = sqlx::Error;

#[derive(Clone, Debug, FromRow, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Only the owner.
    Private,
    /// Anyone logged in to the team app.
    Team,
    /// Anyone with the public link.
    Public,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Private => "private",
            Visibility::Team => "team",
            Visibility::Public => "public",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "private" => Some(Self::Private),
            "team" => Some(Self::Team),
            "public" => Some(Self::Public),
            _ => None,
        }
    }
}

pub mod status {
    pub const RECORDING: &str = "recording";
    pub const PROCESSING: &str = "processing";
    pub const READY: &str = "ready";
    pub const FAILED: &str = "failed";
}

#[derive(Clone, Debug, FromRow, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    pub owner_id: String,
    pub title: String,
    pub status: String,
    pub visibility: String,
    pub share_token: String,
    pub source_mime: Option<String>,
    pub chunk_count: i64,
    pub duration_ms: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub playback_file: Option<String>,
    pub playback_mime: Option<String>,
    pub thumbnail_file: Option<String>,
    pub size_bytes: Option<i64>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub public_comments: bool,
    /// Joined from users.
    pub owner_name: String,
    pub owner_email: String,
    pub comment_count: i64,
}

impl Video {
    pub fn visibility(&self) -> Visibility {
        Visibility::parse(&self.visibility).unwrap_or(Visibility::Private)
    }
    pub fn is_owned_by(&self, user_id: &str) -> bool {
        self.owner_id == user_id
    }
    /// Team members can see team and public videos; private ones only by the owner.
    pub fn can_view(&self, user_id: &str) -> bool {
        self.is_owned_by(user_id) || self.visibility() != Visibility::Private
    }
    pub fn can_edit(&self, user_id: &str) -> bool {
        self.is_owned_by(user_id)
    }
}

const VIDEO_SELECT: &str = "SELECT v.id, v.owner_id, v.title, v.status, v.visibility, v.share_token, v.source_mime, \
    v.chunk_count, v.duration_ms, v.width, v.height, v.playback_file, v.playback_mime, v.thumbnail_file, \
    v.size_bytes, v.error, v.created_at, v.updated_at, v.completed_at, v.public_comments, u.name AS owner_name, \
    u.email AS owner_email, (SELECT COUNT(*) FROM comments c WHERE c.video_id = v.id) AS comment_count \
    FROM videos v JOIN users u ON u.id = v.owner_id";

pub async fn upsert_user(db: &SqlitePool, email: &str, name: Option<&str>) -> sqlx::Result<User> {
    let email = email.trim().to_lowercase();
    if let Some(u) = sqlx::query_as::<_, User>("SELECT id, email, name, created_at FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(db)
        .await?
    {
        return Ok(u);
    }
    let name = name.map(str::to_string).unwrap_or_else(|| default_name(&email));
    sqlx::query("INSERT INTO users (id, email, name, created_at) VALUES (?, ?, ?, ?) ON CONFLICT(email) DO NOTHING")
        .bind(ids::new_id())
        .bind(&email)
        .bind(&name)
        .bind(now_millis())
        .execute(db)
        .await?;
    sqlx::query_as::<_, User>("SELECT id, email, name, created_at FROM users WHERE email = ?")
        .bind(&email)
        .fetch_one(db)
        .await
}

/// "jane.doe@example.com" -> "Jane Doe"
fn default_name(email: &str) -> String {
    email
        .split('@')
        .next()
        .unwrap_or(email)
        .split(['.', '_', '-'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub async fn create_video(db: &SqlitePool, owner_id: &str, title: &str, source_mime: Option<&str>) -> sqlx::Result<Video> {
    let id = ids::new_id();
    let now = now_millis();
    sqlx::query(
        "INSERT INTO videos (id, owner_id, title, status, visibility, share_token, source_mime, created_at, updated_at) \
         VALUES (?, ?, ?, 'recording', 'team', ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(owner_id)
    .bind(clean_title(title))
    .bind(ids::new_share_token())
    .bind(source_mime)
    .bind(now)
    .bind(now)
    .execute(db)
    .await?;
    get_video(db, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub fn clean_title(title: &str) -> String {
    let t: String = title.trim().chars().filter(|c| !c.is_control()).take(200).collect();
    if t.is_empty() { "Untitled recording".into() } else { t }
}

pub async fn get_video(db: &SqlitePool, id: &str) -> sqlx::Result<Option<Video>> {
    sqlx::query_as::<_, Video>(&format!("{VIDEO_SELECT} WHERE v.id = ?")).bind(id).fetch_optional(db).await
}

pub async fn get_video_by_share_token(db: &SqlitePool, token: &str) -> sqlx::Result<Option<Video>> {
    sqlx::query_as::<_, Video>(&format!("{VIDEO_SELECT} WHERE v.share_token = ?")).bind(token).fetch_optional(db).await
}

/// Library listing: everything the user may see (their own videos + non-private team videos).
pub async fn list_videos_for(db: &SqlitePool, user_id: &str, limit: i64) -> sqlx::Result<Vec<Video>> {
    sqlx::query_as::<_, Video>(&format!(
        "{VIDEO_SELECT} WHERE v.owner_id = ?1 OR v.visibility != 'private' ORDER BY v.created_at DESC LIMIT ?2"
    ))
    .bind(user_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

pub async fn rename_video(db: &SqlitePool, id: &str, title: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE videos SET title = ?, updated_at = ? WHERE id = ?")
        .bind(clean_title(title))
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn set_visibility(db: &SqlitePool, id: &str, visibility: Visibility) -> sqlx::Result<()> {
    sqlx::query("UPDATE videos SET visibility = ?, updated_at = ? WHERE id = ?")
        .bind(visibility.as_str())
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

/// Replaces the public share token; every old public link stops working immediately.
pub async fn rotate_share_token(db: &SqlitePool, id: &str) -> sqlx::Result<String> {
    let token = ids::new_share_token();
    sqlx::query("UPDATE videos SET share_token = ?, updated_at = ? WHERE id = ?")
        .bind(&token)
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await?;
    Ok(token)
}

pub async fn delete_video(db: &SqlitePool, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM videos WHERE id = ?").bind(id).execute(db).await.map(|_| ())
}

pub async fn note_chunk(db: &SqlitePool, id: &str, seq: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE videos SET chunk_count = MAX(chunk_count, ?), updated_at = ? WHERE id = ?")
        .bind(seq + 1)
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn mark_processing(
    db: &SqlitePool,
    id: &str,
    chunk_count: i64,
    source_mime: Option<&str>,
    duration_ms: Option<i64>,
) -> sqlx::Result<()> {
    let now = now_millis();
    sqlx::query(
        "UPDATE videos SET status = 'processing', chunk_count = ?, source_mime = COALESCE(?, source_mime), \
         duration_ms = COALESCE(?, duration_ms), completed_at = ?, updated_at = ? WHERE id = ?",
    )
    .bind(chunk_count)
    .bind(source_mime)
    .bind(duration_ms)
    .bind(now)
    .bind(now)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Result of a processing step that produced a playable file.
pub struct PlaybackUpdate<'a> {
    pub file: &'a str,
    pub mime: &'a str,
    pub duration_ms: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub size_bytes: Option<i64>,
}

pub async fn set_playback(db: &SqlitePool, id: &str, p: PlaybackUpdate<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE videos SET status = 'ready', playback_file = ?, playback_mime = ?, \
         duration_ms = COALESCE(?, duration_ms), width = COALESCE(?, width), height = COALESCE(?, height), \
         size_bytes = COALESCE(?, size_bytes), error = NULL, updated_at = ? WHERE id = ?",
    )
    .bind(p.file)
    .bind(p.mime)
    .bind(p.duration_ms)
    .bind(p.width)
    .bind(p.height)
    .bind(p.size_bytes)
    .bind(now_millis())
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn set_thumbnail(db: &SqlitePool, id: &str, file: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE videos SET thumbnail_file = ?, updated_at = ? WHERE id = ?")
        .bind(file)
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn mark_failed(db: &SqlitePool, id: &str, error: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE videos SET status = 'failed', error = ?, updated_at = ? WHERE id = ?")
        .bind(error.chars().take(2000).collect::<String>())
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn set_public_comments(db: &SqlitePool, id: &str, on: bool) -> sqlx::Result<()> {
    sqlx::query("UPDATE videos SET public_comments = ?, updated_at = ? WHERE id = ?")
        .bind(on)
        .bind(now_millis())
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

// ---------------------------------------------------------------- comments

pub const MAX_COMMENT_CHARS: usize = 2000;
pub const MAX_GUEST_NAME_CHARS: usize = 60;

#[derive(Clone, Debug, FromRow, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub video_id: String,
    pub user_id: Option<String>,
    pub guest_name: Option<String>,
    pub author_name: String,
    pub body: String,
    pub timestamp_ms: Option<i64>,
    pub created_at: i64,
}

const COMMENT_SELECT: &str = "SELECT c.id, c.video_id, c.user_id, c.guest_name, COALESCE(u.name, c.guest_name) AS author_name, \
    c.body, c.timestamp_ms, c.created_at FROM comments c LEFT JOIN users u ON u.id = c.user_id";

/// Trims, drops control characters (keeping newlines), limits length. None if nothing is left.
pub fn clean_comment(body: &str) -> Option<String> {
    let t: String = body.trim().chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_COMMENT_CHARS).collect();
    let t = t.trim().to_string();
    (!t.is_empty()).then_some(t)
}

pub fn clean_guest_name(name: &str) -> Option<String> {
    let t: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_GUEST_NAME_CHARS).collect();
    let t = t.trim().to_string();
    (!t.is_empty()).then_some(t)
}

pub async fn list_comments(db: &SqlitePool, video_id: &str) -> sqlx::Result<Vec<Comment>> {
    sqlx::query_as::<_, Comment>(&format!("{COMMENT_SELECT} WHERE c.video_id = ? ORDER BY c.created_at, c.id"))
        .bind(video_id)
        .fetch_all(db)
        .await
}

pub async fn get_comment(db: &SqlitePool, id: &str) -> sqlx::Result<Option<Comment>> {
    sqlx::query_as::<_, Comment>(&format!("{COMMENT_SELECT} WHERE c.id = ?")).bind(id).fetch_optional(db).await
}

/// `author` is either a team member's user id or a guest's display name.
pub enum Author<'a> {
    User(&'a str),
    Guest(&'a str),
}

pub async fn add_comment(
    db: &SqlitePool,
    video_id: &str,
    author: Author<'_>,
    body: &str,
    timestamp_ms: Option<i64>,
) -> sqlx::Result<Comment> {
    let id = ids::new_id();
    let (user_id, guest_name) = match author {
        Author::User(u) => (Some(u), None),
        Author::Guest(g) => (None, Some(g)),
    };
    sqlx::query(
        "INSERT INTO comments (id, video_id, user_id, guest_name, body, timestamp_ms, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(video_id)
    .bind(user_id)
    .bind(guest_name)
    .bind(body)
    .bind(timestamp_ms.filter(|t| *t >= 0))
    .bind(now_millis())
    .execute(db)
    .await?;
    get_comment(db, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn delete_comment(db: &SqlitePool, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM comments WHERE id = ?").bind(id).execute(db).await.map(|_| ())
}

/// Guest comments on a video since `since_ms` (simple flood protection for public links).
pub async fn recent_guest_comments(db: &SqlitePool, video_id: &str, since_ms: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM comments WHERE video_id = ? AND guest_name IS NOT NULL AND created_at > ?")
        .bind(video_id)
        .bind(since_ms)
        .fetch_one(db)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_cleaning() {
        assert_eq!(clean_comment("  \u{7} "), None);
        assert_eq!(clean_comment(" Ship it!\nThanks \u{7}").as_deref(), Some("Ship it!\nThanks"));
        assert_eq!(clean_comment(&"x".repeat(5000)).unwrap().len(), MAX_COMMENT_CHARS);
        assert_eq!(clean_guest_name("  Jan de Vries  ").as_deref(), Some("Jan de Vries"));
        assert_eq!(clean_guest_name("\u{0}"), None);
    }

    #[tokio::test]
    async fn comments_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("t.sqlite")).await.unwrap();
        let owner = upsert_user(&db, "owner@acme.com", None).await.unwrap();
        let v = create_video(&db, &owner.id, "Demo", None).await.unwrap();
        let a = add_comment(&db, &v.id, Author::User(&owner.id), "Nice", Some(4200)).await.unwrap();
        let b = add_comment(&db, &v.id, Author::Guest("Jan"), "Question", None).await.unwrap();
        assert_eq!(a.author_name, "Owner");
        assert_eq!((b.author_name.as_str(), b.user_id.as_deref()), ("Jan", None));
        assert_eq!(list_comments(&db, &v.id).await.unwrap().len(), 2);
        assert_eq!(get_video(&db, &v.id).await.unwrap().unwrap().comment_count, 2);
        assert_eq!(recent_guest_comments(&db, &v.id, 0).await.unwrap(), 1);
        delete_video(&db, &v.id).await.unwrap();
        assert!(get_comment(&db, &a.id).await.unwrap().is_none(), "comments go with the video");
    }

    #[test]
    fn names_from_emails() {
        assert_eq!(default_name("jane.doe@example.com"), "Jane Doe");
        assert_eq!(default_name("sam@example.com"), "Sam");
    }

    fn video(owner: &str, visibility: &str) -> Video {
        Video {
            id: "abcdefABCDEF".into(),
            owner_id: owner.into(),
            title: "t".into(),
            status: status::READY.into(),
            visibility: visibility.into(),
            share_token: "x".into(),
            source_mime: None,
            chunk_count: 0,
            duration_ms: None,
            width: None,
            height: None,
            playback_file: None,
            playback_mime: None,
            thumbnail_file: None,
            size_bytes: None,
            error: None,
            created_at: 0,
            updated_at: 0,
            completed_at: None,
            public_comments: false,
            owner_name: "o".into(),
            owner_email: "o@x".into(),
            comment_count: 0,
        }
    }

    #[test]
    fn permissions() {
        let private = video("alice", "private");
        assert!(private.can_view("alice") && !private.can_view("bob"));
        let team = video("alice", "team");
        assert!(team.can_view("bob") && !team.can_edit("bob") && team.can_edit("alice"));
        let unknown = video("alice", "bogus");
        assert!(!unknown.can_view("bob"), "unknown visibility is treated as private");
    }

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(clean_title("  \u{7}  "), "Untitled recording");
        assert_eq!(clean_title(" Demo\n"), "Demo");
        assert_eq!(clean_title(&"x".repeat(500)).len(), 200);
    }
}
