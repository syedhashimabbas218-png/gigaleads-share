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
    /// Unique viewers other than the owner.
    pub view_count: i64,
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
    u.email AS owner_email, (SELECT COUNT(*) FROM comments c WHERE c.video_id = v.id) AS comment_count, \
    (SELECT COUNT(*) FROM views w WHERE w.video_id = v.id AND w.user_id IS NOT v.owner_id) AS view_count \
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

// ---------------------------------------------------------------- views

/// Someone has "viewed" a video once they've watched this much of it (or all of a shorter one).
pub const VIEW_AFTER_MS: i64 = 3000;

/// Who is watching: a signed-in team member, or a browser on the public link (its random key).
#[derive(Clone, Copy, Debug)]
pub enum Viewer<'a> {
    User(&'a str),
    Anonymous(&'a str),
}

impl Viewer<'_> {
    fn key(&self) -> String {
        match self {
            Viewer::User(u) => format!("u:{u}"),
            Viewer::Anonymous(k) => format!("a:{k}"),
        }
    }
    fn user_id(&self) -> Option<&str> {
        match self {
            Viewer::User(u) => Some(u),
            Viewer::Anonymous(_) => None,
        }
    }
}

/// The random key a browser sends on the public page: 16-40 letters and digits.
pub fn is_valid_viewer_key(key: &str) -> bool {
    (16..=40).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Records a view, or updates it while they keep watching. `watched_ms` is how much of the video
/// this sitting has covered so far; the row keeps the best sitting.
pub async fn record_view(db: &SqlitePool, video_id: &str, viewer: Viewer<'_>, watched_ms: i64, completed: bool) -> sqlx::Result<()> {
    let now = now_millis();
    sqlx::query(
        "INSERT INTO views (video_id, viewer_key, user_id, watched_ms, completed, first_at, last_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (video_id, viewer_key) DO UPDATE SET watched_ms = MAX(watched_ms, excluded.watched_ms), \
         completed = MAX(completed, excluded.completed), last_at = excluded.last_at",
    )
    .bind(video_id)
    .bind(viewer.key())
    .bind(viewer.user_id())
    .bind(watched_ms.clamp(0, 24 * 3600 * 1000))
    .bind(completed)
    .bind(now)
    .bind(now)
    .execute(db)
    .await
    .map(|_| ())
}

#[derive(Clone, Debug, FromRow, Serialize, Deserialize)]
pub struct ViewRow {
    pub user_id: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub watched_ms: i64,
    pub completed: bool,
    pub first_at: i64,
    pub last_at: i64,
}

/// Everyone who watched, most recent first (the owner's own plays aren't recorded).
pub async fn list_views(db: &SqlitePool, video_id: &str) -> sqlx::Result<Vec<ViewRow>> {
    sqlx::query_as::<_, ViewRow>(
        "SELECT w.user_id, u.name, u.email, w.watched_ms, w.completed, w.first_at, w.last_at FROM views w \
         LEFT JOIN users u ON u.id = w.user_id JOIN videos v ON v.id = w.video_id \
         WHERE w.video_id = ? AND w.user_id IS NOT v.owner_id ORDER BY w.last_at DESC",
    )
    .bind(video_id)
    .fetch_all(db)
    .await
}

/// Team members (anyone who has signed in) other than the owner who haven't watched yet.
pub async fn not_viewed_by(db: &SqlitePool, video_id: &str, owner_id: &str) -> sqlx::Result<Vec<User>> {
    sqlx::query_as::<_, User>(
        "SELECT id, email, name, created_at FROM users WHERE id != ? \
         AND id NOT IN (SELECT user_id FROM views WHERE video_id = ? AND user_id IS NOT NULL) ORDER BY name COLLATE NOCASE",
    )
    .bind(owner_id)
    .bind(video_id)
    .fetch_all(db)
    .await
}

// ---------------------------------------------------------------- reactions

#[derive(Clone, Debug, FromRow, Serialize, Deserialize)]
pub struct Reaction {
    pub id: String,
    pub video_id: String,
    pub user_id: Option<String>,
    pub viewer_key: Option<String>,
    pub author_name: String,
    pub emoji: String,
    pub timestamp_ms: Option<i64>,
    pub created_at: i64,
}

const REACTION_SELECT: &str = "SELECT r.id, r.video_id, r.user_id, r.viewer_key, \
    COALESCE(u.name, r.guest_name, 'Guest') AS author_name, r.emoji, r.timestamp_ms, r.created_at \
    FROM reactions r LEFT JOIN users u ON u.id = r.user_id";

/// Who reacted: a team member, or a browser on the public link (with the name it commented under, if any).
#[derive(Clone, Copy, Debug)]
pub enum Reactor<'a> {
    User(&'a str),
    Guest { key: &'a str, name: Option<&'a str> },
}

impl Reactor<'_> {
    /// Whether this reaction was made by them.
    pub fn made(&self, r: &Reaction) -> bool {
        match self {
            Reactor::User(u) => r.user_id.as_deref() == Some(*u),
            Reactor::Guest { key, .. } => r.viewer_key.as_deref() == Some(*key),
        }
    }
}

pub async fn list_reactions(db: &SqlitePool, video_id: &str) -> sqlx::Result<Vec<Reaction>> {
    sqlx::query_as::<_, Reaction>(&format!("{REACTION_SELECT} WHERE r.video_id = ? ORDER BY r.created_at, r.id"))
        .bind(video_id)
        .fetch_all(db)
        .await
}

pub async fn get_reaction(db: &SqlitePool, id: &str) -> sqlx::Result<Option<Reaction>> {
    sqlx::query_as::<_, Reaction>(&format!("{REACTION_SELECT} WHERE r.id = ?")).bind(id).fetch_optional(db).await
}

/// `emoji` must already be checked against the allowed set.
pub async fn add_reaction(
    db: &SqlitePool,
    video_id: &str,
    by: Reactor<'_>,
    emoji: &str,
    timestamp_ms: Option<i64>,
) -> sqlx::Result<Reaction> {
    let id = ids::new_id();
    let (user_id, viewer_key, guest_name) = match by {
        Reactor::User(u) => (Some(u), None, None),
        Reactor::Guest { key, name } => (None, Some(key), name),
    };
    sqlx::query(
        "INSERT INTO reactions (id, video_id, user_id, viewer_key, guest_name, emoji, timestamp_ms, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(video_id)
    .bind(user_id)
    .bind(viewer_key)
    .bind(guest_name)
    .bind(emoji)
    .bind(timestamp_ms.filter(|t| *t >= 0))
    .bind(now_millis())
    .execute(db)
    .await?;
    get_reaction(db, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn delete_reaction(db: &SqlitePool, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM reactions WHERE id = ?").bind(id).execute(db).await.map(|_| ())
}

/// Reactions from the public link on a video since `since_ms`, all guests together and from
/// one browser (flood protection).
pub async fn recent_guest_reactions(db: &SqlitePool, video_id: &str, key: &str, since_ms: i64) -> sqlx::Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(viewer_key = ?), 0) FROM reactions \
         WHERE video_id = ? AND viewer_key IS NOT NULL AND created_at > ?",
    )
    .bind(key)
    .bind(video_id)
    .bind(since_ms)
    .fetch_one(db)
    .await
}

/// Videos this user has watched (by video id).
pub async fn watched_video_ids(db: &SqlitePool, user_id: &str) -> sqlx::Result<std::collections::HashSet<String>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT video_id FROM views WHERE user_id = ?").bind(user_id).fetch_all(db).await?;
    Ok(rows.into_iter().map(|(v,)| v).collect())
}

/// Something that happened on one of the user's videos.
#[derive(Clone, Debug, FromRow, Serialize, Deserialize)]
pub struct Activity {
    /// comment | reaction | view
    pub kind: String,
    pub video_id: String,
    pub video_title: String,
    pub who: String,
    pub is_guest: bool,
    /// Comment text or the emoji.
    pub text: Option<String>,
    pub timestamp_ms: Option<i64>,
    pub at: i64,
}

/// Newest comments, reactions and views by other people on the user's videos.
pub async fn activity_for(db: &SqlitePool, owner_id: &str, limit: i64) -> sqlx::Result<Vec<Activity>> {
    sqlx::query_as::<_, Activity>(
        "SELECT * FROM ( \
           SELECT 'comment' AS kind, c.video_id, v.title AS video_title, COALESCE(cu.name, c.guest_name, 'Someone') AS who, (c.user_id IS NULL) AS is_guest, \
                  c.body AS text, c.timestamp_ms, c.created_at AS at \
             FROM comments c JOIN videos v ON v.id = c.video_id LEFT JOIN users cu ON cu.id = c.user_id \
            WHERE v.owner_id = ?1 AND c.user_id IS NOT ?1 \
           UNION ALL \
           SELECT 'reaction', r.video_id, v.title, COALESCE(u.name, r.guest_name, 'Someone with the link'), (r.user_id IS NULL), \
                  r.emoji, r.timestamp_ms, r.created_at \
             FROM reactions r JOIN videos v ON v.id = r.video_id LEFT JOIN users u ON u.id = r.user_id \
            WHERE v.owner_id = ?1 AND r.user_id IS NOT ?1 \
           UNION ALL \
           SELECT 'view', w.video_id, v.title, COALESCE(u.name, 'Someone with the link'), (w.user_id IS NULL), \
                  NULL, NULL, w.first_at \
             FROM views w JOIN videos v ON v.id = w.video_id LEFT JOIN users u ON u.id = w.user_id \
            WHERE v.owner_id = ?1 AND w.user_id IS NOT ?1 \
         ) ORDER BY at DESC LIMIT ?2",
    )
    .bind(owner_id)
    .bind(limit)
    .fetch_all(db)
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

    #[tokio::test]
    async fn views_count_unique_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("t.sqlite")).await.unwrap();
        let owner = upsert_user(&db, "owner@acme.com", None).await.unwrap();
        let sam = upsert_user(&db, "sam@acme.com", None).await.unwrap();
        let kim = upsert_user(&db, "kim@acme.com", None).await.unwrap();
        let v = create_video(&db, &owner.id, "Demo", None).await.unwrap();
        record_view(&db, &v.id, Viewer::User(&sam.id), 4000, false).await.unwrap();
        record_view(&db, &v.id, Viewer::User(&sam.id), 2000, false).await.unwrap();
        record_view(&db, &v.id, Viewer::User(&sam.id), 3000, true).await.unwrap();
        record_view(&db, &v.id, Viewer::Anonymous("abcdefghijklmnop"), 5000, false).await.unwrap();
        // Stray owner rows (say, from before a rule change) never count.
        record_view(&db, &v.id, Viewer::User(&owner.id), 5000, false).await.unwrap();
        assert_eq!(get_video(&db, &v.id).await.unwrap().unwrap().view_count, 2);
        let views = list_views(&db, &v.id).await.unwrap();
        assert_eq!(views.len(), 2);
        let s = views.iter().find(|w| w.user_id.as_deref() == Some(sam.id.as_str())).unwrap();
        assert_eq!((s.watched_ms, s.completed, s.name.as_deref()), (4000, true, Some("Sam")), "keeps the best sitting");
        let not_yet: Vec<String> = not_viewed_by(&db, &v.id, &owner.id).await.unwrap().into_iter().map(|u| u.id).collect();
        assert_eq!(not_yet, vec![kim.id]);
        assert!(is_valid_viewer_key("abcdefghijklmnop") && !is_valid_viewer_key("short") && !is_valid_viewer_key("abcdefghijklmnop:"));
    }

    #[tokio::test]
    async fn reactions_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("t.sqlite")).await.unwrap();
        let owner = upsert_user(&db, "owner@acme.com", None).await.unwrap();
        let v = create_video(&db, &owner.id, "Demo", None).await.unwrap();
        let mine = add_reaction(&db, &v.id, Reactor::User(&owner.id), "🎉", Some(1500)).await.unwrap();
        let guest = Reactor::Guest { key: "abcdefghijklmnop", name: None };
        let g = add_reaction(&db, &v.id, guest, "👍", Some(-5)).await.unwrap();
        assert_eq!((mine.author_name.as_str(), mine.timestamp_ms), ("Owner", Some(1500)));
        assert_eq!((g.author_name.as_str(), g.timestamp_ms), ("Guest", None));
        assert!(guest.made(&g) && !guest.made(&mine) && Reactor::User(&owner.id).made(&mine));
        assert_eq!(recent_guest_reactions(&db, &v.id, "abcdefghijklmnop", 0).await.unwrap(), (1, 1));
        assert_eq!(recent_guest_reactions(&db, &v.id, "someoneelse12345", 0).await.unwrap(), (1, 0));
        delete_reaction(&db, &g.id).await.unwrap();
        assert_eq!(list_reactions(&db, &v.id).await.unwrap().len(), 1);
        delete_video(&db, &v.id).await.unwrap();
        assert!(get_reaction(&db, &mine.id).await.unwrap().is_none(), "reactions go with the video");
    }

    #[tokio::test]
    async fn activity_lists_what_others_did() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("t.sqlite")).await.unwrap();
        let owner = upsert_user(&db, "owner@acme.com", None).await.unwrap();
        let sam = upsert_user(&db, "sam@acme.com", None).await.unwrap();
        let v = create_video(&db, &owner.id, "Demo", None).await.unwrap();
        add_comment(&db, &v.id, Author::User(&owner.id), "My own note", None).await.unwrap();
        add_comment(&db, &v.id, Author::User(&sam.id), "Looks good", Some(4200)).await.unwrap();
        add_comment(&db, &v.id, Author::Guest("Jan"), "Question", None).await.unwrap();
        add_reaction(&db, &v.id, Reactor::User(&sam.id), "👏", Some(1500)).await.unwrap();
        record_view(&db, &v.id, Viewer::User(&sam.id), 4000, true).await.unwrap();
        record_view(&db, &v.id, Viewer::User(&owner.id), 4000, true).await.unwrap();
        let items = activity_for(&db, &owner.id, 10).await.unwrap();
        let mut kinds: Vec<(String, String)> = items.iter().map(|a| (a.kind.clone(), a.who.clone())).collect();
        kinds.sort();
        assert_eq!(
            kinds,
            vec![
                ("comment".into(), "Jan".into()),
                ("comment".into(), "Sam".into()),
                ("reaction".into(), "Sam".into()),
                ("view".into(), "Sam".into()),
            ],
            "the owner's own comment and view are left out"
        );
        let c = items.iter().find(|a| a.kind == "comment" && a.who == "Sam").unwrap();
        assert_eq!((c.text.as_deref(), c.timestamp_ms, c.video_title.as_str(), c.is_guest), (Some("Looks good"), Some(4200), "Demo", false));
        assert!(items.iter().any(|a| a.who == "Jan" && a.is_guest));
        assert!(activity_for(&db, &sam.id, 10).await.unwrap().is_empty());
        assert!(watched_video_ids(&db, &sam.id).await.unwrap().contains(&v.id));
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
            view_count: 0,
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
