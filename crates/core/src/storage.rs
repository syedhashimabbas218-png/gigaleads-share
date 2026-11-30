//! Files on the VPS disk. Layout (all under DATA_DIR):
//!
//! ```text
//! videos/<id>/chunks/000000.part   upload chunks while recording
//! videos/<id>/raw.<ext>            chunks joined after "stop"
//! videos/<id>/play.<ext>           quick remux, playable seconds after stop
//! videos/<id>/video.mp4            background H.264 re-encode (final, smaller)
//! videos/<id>/thumb.jpg
//! secrets/                          generated keys
//! backup/reel.sqlite                consistent DB copy for backups
//! ```

use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt;

use crate::ids;

#[derive(Clone, Debug)]
pub struct Storage {
    root: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("invalid video id")]
    InvalidId,
    #[error("invalid file name")]
    InvalidFile,
    #[error("missing chunks: {0:?}")]
    MissingChunks(Vec<i64>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Upper bound on chunks per recording (2s chunks => ~55 hours).
pub const MAX_CHUNKS: i64 = 100_000;

impl Storage {
    pub fn new(root: &Path) -> Self {
        Self { root: root.to_path_buf() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub async fn ensure_layout(&self) -> std::io::Result<()> {
        for d in ["videos", "secrets", "backup", "tmp"] {
            tokio::fs::create_dir_all(self.root.join(d)).await?;
        }
        Ok(())
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.root.join("backup")
    }

    pub fn video_dir(&self, id: &str) -> Result<PathBuf, StorageError> {
        if !ids::is_valid_id(id) {
            return Err(StorageError::InvalidId);
        }
        Ok(self.root.join("videos").join(id))
    }

    /// Path of a named file inside a video's directory. Only simple names are allowed.
    pub fn file_path(&self, id: &str, file: &str) -> Result<PathBuf, StorageError> {
        if !is_safe_file_name(file) {
            return Err(StorageError::InvalidFile);
        }
        Ok(self.video_dir(id)?.join(file))
    }

    fn chunk_path(&self, id: &str, seq: i64) -> Result<PathBuf, StorageError> {
        Ok(self.video_dir(id)?.join("chunks").join(format!("{seq:06}.part")))
    }

    /// Writes one upload chunk atomically. Re-uploading the same chunk (a retry) just replaces it.
    pub async fn write_chunk(&self, id: &str, seq: i64, data: &[u8]) -> Result<(), StorageError> {
        if !(0..MAX_CHUNKS).contains(&seq) {
            return Err(StorageError::InvalidFile);
        }
        let path = self.chunk_path(id, seq)?;
        tokio::fs::create_dir_all(path.parent().expect("chunk has parent")).await?;
        let tmp = path.with_extension(format!("tmp{}", ids::random_base62(6)));
        let mut f = tokio::fs::File::create(&tmp).await?;
        f.write_all(data).await?;
        f.sync_data().await?;
        drop(f);
        tokio::fs::rename(&tmp, &path).await?;
        Ok(())
    }

    /// Returns the sequence numbers in `0..count` that haven't been uploaded.
    pub async fn missing_chunks(&self, id: &str, count: i64) -> Result<Vec<i64>, StorageError> {
        let mut missing = Vec::new();
        for seq in 0..count.min(MAX_CHUNKS) {
            if tokio::fs::metadata(self.chunk_path(id, seq)?).await.is_err() {
                missing.push(seq);
                if missing.len() >= 100 {
                    break;
                }
            }
        }
        Ok(missing)
    }

    /// Concatenates chunks 0..count (MediaRecorder timeslices form one continuous file) into
    /// `raw.<ext>` and removes the chunks.
    pub async fn assemble(&self, id: &str, count: i64, ext: &str) -> Result<PathBuf, StorageError> {
        let missing = self.missing_chunks(id, count).await?;
        if !missing.is_empty() {
            return Err(StorageError::MissingChunks(missing));
        }
        let out_path = self.file_path(id, &format!("raw.{ext}"))?;
        let tmp = out_path.with_extension("assembling");
        let mut out = tokio::fs::File::create(&tmp).await?;
        for seq in 0..count {
            let mut part = tokio::fs::File::open(self.chunk_path(id, seq)?).await?;
            tokio::io::copy(&mut part, &mut out).await?;
        }
        out.sync_all().await?;
        drop(out);
        tokio::fs::rename(&tmp, &out_path).await?;
        let _ = tokio::fs::remove_dir_all(self.video_dir(id)?.join("chunks")).await;
        Ok(out_path)
    }

    pub async fn remove_file(&self, id: &str, file: &str) {
        if let Ok(p) = self.file_path(id, file) {
            let _ = tokio::fs::remove_file(p).await;
        }
    }

    pub async fn delete_video(&self, id: &str) -> Result<(), StorageError> {
        match tokio::fs::remove_dir_all(self.video_dir(id)?).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

pub fn is_safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// File extension for a MediaRecorder MIME type.
pub fn ext_for_mime(mime: &str) -> &'static str {
    if mime.starts_with("video/mp4") { "mp4" } else { "webm" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chunks_assemble_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::new(dir.path());
        s.ensure_layout().await.unwrap();
        let id = crate::ids::new_id();
        // Upload out of order, with a retry of chunk 1.
        s.write_chunk(&id, 2, b"cc").await.unwrap();
        s.write_chunk(&id, 0, b"aa").await.unwrap();
        s.write_chunk(&id, 1, b"xx").await.unwrap();
        s.write_chunk(&id, 1, b"bb").await.unwrap();
        assert_eq!(s.missing_chunks(&id, 4).await.unwrap(), vec![3]);
        assert!(matches!(s.assemble(&id, 4, "webm").await, Err(StorageError::MissingChunks(_))));
        let raw = s.assemble(&id, 3, "webm").await.unwrap();
        assert_eq!(tokio::fs::read(raw).await.unwrap(), b"aabbcc");
        assert!(!s.video_dir(&id).unwrap().join("chunks").exists());
    }

    #[test]
    fn rejects_unsafe_paths() {
        let s = Storage::new(Path::new("/data"));
        assert!(s.file_path("abcdefABCDEF", "../secrets").is_err());
        assert!(s.file_path("abcdefABCDEF", ".hidden").is_err());
        assert!(s.file_path("../../etc/pa", "x").is_err());
        assert!(s.file_path("abcdefABCDEF", "video.mp4").is_ok());
    }
}
