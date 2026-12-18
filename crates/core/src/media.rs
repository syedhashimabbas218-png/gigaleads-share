//! The uncut recording behind each video, its "Clean sound" state and its edits.

use sqlx::{FromRow, SqlitePool};

use crate::{edits::Cuts, models::PlaybackUpdate, now_millis};

pub mod clean {
    pub const PENDING: &str = "pending";
    pub const READY: &str = "ready";
    /// No sound to clean, or this server can't clean.
    pub const NONE: &str = "none";
    pub const FAILED: &str = "failed";
}

#[derive(Clone, Debug, FromRow)]
pub struct MediaRow {
    pub video_id: String,
    pub base_file: String,
    pub base_duration_ms: Option<i64>,
    pub base_audio: String,
    pub clean_sound: bool,
    pub clean_state: String,
    pub original_audio: Option<String>,
    pub clean_audio: Option<String>,
    pub peaks_json: Option<String>,
    pub cuts_json: String,
    pub applied_cuts_json: String,
    pub rev: i64,
    pub applied_rev: i64,
    pub render_error: Option<String>,
    pub captions_file: Option<String>,
    pub updated_at: i64,
}

impl MediaRow {
    pub fn cuts(&self) -> Cuts {
        Cuts::parse(&self.cuts_json)
    }
    pub fn applied_cuts(&self) -> Cuts {
        Cuts::parse(&self.applied_cuts_json)
    }
    pub fn peaks(&self) -> Vec<u8> {
        self.peaks_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
    }
    /// The base file is the background re-encode (edits and sound changes can be applied).
    pub fn is_final_base(&self) -> bool {
        !self.base_file.starts_with("play.")
    }
    /// The sound the shared video should have.
    pub fn wanted_audio(&self) -> &'static str {
        if self.clean_sound && self.clean_state == clean::READY && self.clean_audio.is_some() {
            "clean"
        } else {
            "original"
        }
    }
    /// The saved edits or sound aren't in the shared video yet.
    pub fn is_rendering(&self) -> bool {
        self.render_error.is_none()
            && (self.cuts() != self.applied_cuts() || (self.is_final_base() && self.wanted_audio() != self.base_audio))
    }
}

pub async fn get(db: &SqlitePool, video_id: &str) -> sqlx::Result<Option<MediaRow>> {
    sqlx::query_as::<_, MediaRow>("SELECT * FROM video_media WHERE video_id = ?").bind(video_id).fetch_optional(db).await
}

/// Called when the recording first becomes playable.
pub async fn create(db: &SqlitePool, video_id: &str, base_file: &str, duration_ms: Option<i64>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO video_media (video_id, base_file, base_duration_ms, updated_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT (video_id) DO UPDATE SET base_file = excluded.base_file, \
         base_duration_ms = COALESCE(excluded.base_duration_ms, base_duration_ms), updated_at = excluded.updated_at \
         WHERE video_media.base_file LIKE 'play.%'",
    )
    .bind(video_id)
    .bind(base_file)
    .bind(duration_ms)
    .bind(now_millis())
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn set_base(db: &SqlitePool, video_id: &str, base_file: &str, base_audio: &str, duration_ms: Option<i64>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE video_media SET base_file = ?, base_audio = ?, base_duration_ms = COALESCE(?, base_duration_ms), \
         updated_at = ? WHERE video_id = ?",
    )
    .bind(base_file)
    .bind(base_audio)
    .bind(duration_ms)
    .bind(now_millis())
    .bind(video_id)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn set_clean(
    db: &SqlitePool,
    video_id: &str,
    state: &str,
    original: Option<&str>,
    clean: Option<&str>,
    peaks: Option<&[u8]>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE video_media SET clean_state = ?, original_audio = COALESCE(?, original_audio), \
         clean_audio = COALESCE(?, clean_audio), peaks_json = COALESCE(?, peaks_json), updated_at = ? WHERE video_id = ?",
    )
    .bind(state)
    .bind(original)
    .bind(clean)
    .bind(peaks.map(|p| serde_json::to_string(p).unwrap_or_default()))
    .bind(now_millis())
    .bind(video_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Saves the owner's edits and sound choice. Returns the new revision.
pub async fn save_edits(db: &SqlitePool, video_id: &str, cuts: &Cuts, clean_sound: bool) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "UPDATE video_media SET cuts_json = ?, clean_sound = ?, rev = rev + 1, render_error = NULL, updated_at = ? \
         WHERE video_id = ? RETURNING rev",
    )
    .bind(cuts.to_json())
    .bind(clean_sound)
    .bind(now_millis())
    .bind(video_id)
    .fetch_one(db)
    .await
}

pub async fn set_render_error(db: &SqlitePool, video_id: &str, message: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE video_media SET render_error = ?, updated_at = ? WHERE video_id = ?")
        .bind(message)
        .bind(now_millis())
        .bind(video_id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn set_captions(db: &SqlitePool, video_id: &str, file: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE video_media SET captions_file = ?, updated_at = ? WHERE video_id = ?")
        .bind(file)
        .bind(now_millis())
        .bind(video_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// The rendered video is in place: switch playback to it, and move comment and reaction times
/// from the old edit to the new one, all at once.
pub async fn apply(
    db: &SqlitePool,
    video_id: &str,
    old: &Cuts,
    new: &Cuts,
    rev: i64,
    playback: PlaybackUpdate<'_>,
    captions_file: Option<&str>,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let now = now_millis();
    sqlx::query(
        "UPDATE videos SET status = 'ready', playback_file = ?, playback_mime = ?, duration_ms = COALESCE(?, duration_ms), \
         width = COALESCE(?, width), height = COALESCE(?, height), size_bytes = COALESCE(?, size_bytes), error = NULL, \
         updated_at = ? WHERE id = ?",
    )
    .bind(playback.file)
    .bind(playback.mime)
    .bind(playback.duration_ms)
    .bind(playback.width)
    .bind(playback.height)
    .bind(playback.size_bytes)
    .bind(now)
    .bind(video_id)
    .execute(&mut *tx)
    .await?;
    if old != new {
        for table in ["comments", "reactions"] {
            let rows: Vec<(String, i64)> =
                sqlx::query_as(&format!("SELECT id, timestamp_ms FROM {table} WHERE video_id = ? AND timestamp_ms IS NOT NULL"))
                    .bind(video_id)
                    .fetch_all(&mut *tx)
                    .await?;
            for (id, t) in rows {
                let moved = crate::edits::remap(old, new, t);
                if moved != t {
                    sqlx::query(&format!("UPDATE {table} SET timestamp_ms = ? WHERE id = ?")).bind(moved).bind(&id).execute(&mut *tx).await?;
                }
            }
        }
    }
    sqlx::query(
        "UPDATE video_media SET applied_cuts_json = ?, applied_rev = ?, captions_file = ?, render_error = NULL, updated_at = ? \
         WHERE video_id = ?",
    )
    .bind(new.to_json())
    .bind(rev)
    .bind(captions_file)
    .bind(now)
    .bind(video_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}
