//! Background processing. Jobs live in the `jobs` table so they survive restarts.
//!
//! Two lanes so a long re-encode never delays the "link works seconds after stop" step:
//! - fast: `finalize` (join chunks, remux to a seekable file, thumbnail), `cleanup`
//! - slow: `transcode` (re-encode to a smaller H.264/AAC MP4), `clean` (remove background
//!   noise), `render` (apply the owner's edits and sound choice to the shared file)

use std::{path::Path, process::Stdio, sync::Arc, time::Duration};

use serde::Deserialize;
use sqlx::SqlitePool;
use tokio::{process::Command, sync::Notify};

use crate::{
    ai, db, denoise,
    edits::Cuts,
    media::{self, clean},
    models::{self, status, PlaybackUpdate},
    now_millis,
    storage::ext_for_mime,
    Ctx,
};

pub mod kind {
    pub const FINALIZE: &str = "finalize";
    pub const TRANSCODE: &str = "transcode";
    pub const CLEANUP: &str = "cleanup";
    pub const TRANSCRIBE: &str = "transcribe";
    pub const SUMMARIZE: &str = "summarize";
    pub const CLEAN: &str = "clean";
    pub const RENDER: &str = "render";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Fast,
    Slow,
    /// Transcription and summaries: network-bound, kept apart from FFmpeg work.
    Ai,
}

impl Lane {
    fn as_str(self) -> &'static str {
        match self {
            Lane::Fast => "fast",
            Lane::Slow => "slow",
            Lane::Ai => "ai",
        }
    }
    fn for_kind(kind: &str) -> Self {
        match kind {
            kind::TRANSCODE | kind::CLEAN | kind::RENDER => Lane::Slow,
            kind::TRANSCRIBE | kind::SUMMARIZE => Lane::Ai,
            _ => Lane::Fast,
        }
    }
}

const MAX_ATTEMPTS: i64 = 3;

/// A failure that retrying can't fix (e.g. the upload contains no video at all).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Permanent(pub String);
/// Old playable files are kept this long after the final MP4 replaces them, so anyone
/// mid-playback isn't cut off.
const CLEANUP_DELAY_MS: i64 = 60 * 60 * 1000;

#[derive(Clone)]
pub struct JobQueue {
    fast: Arc<Notify>,
    slow: Arc<Notify>,
    ai: Arc<Notify>,
}

impl Default for JobQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl JobQueue {
    pub fn new() -> Self {
        Self { fast: Arc::new(Notify::new()), slow: Arc::new(Notify::new()), ai: Arc::new(Notify::new()) }
    }

    fn notify(&self, lane: Lane) -> &Notify {
        match lane {
            Lane::Fast => &self.fast,
            Lane::Slow => &self.slow,
            Lane::Ai => &self.ai,
        }
    }

    pub async fn enqueue(&self, db: &SqlitePool, video_id: &str, kind: &str) -> sqlx::Result<()> {
        self.enqueue_at(db, video_id, kind, now_millis()).await
    }

    pub async fn enqueue_at(&self, db: &SqlitePool, video_id: &str, kind: &str, run_after: i64) -> sqlx::Result<()> {
        let lane = Lane::for_kind(kind);
        let now = now_millis();
        sqlx::query(
            "INSERT INTO jobs (video_id, kind, lane, status, run_after, created_at, updated_at) VALUES (?, ?, ?, 'queued', ?, ?, ?)",
        )
        .bind(video_id)
        .bind(kind)
        .bind(lane.as_str())
        .bind(run_after)
        .bind(now)
        .bind(now)
        .execute(db)
        .await?;
        self.notify(lane).notify_one();
        Ok(())
    }
}

/// Starts the job workers and housekeeping tasks.
pub async fn start(ctx: Ctx) -> anyhow::Result<()> {
    // Jobs that were running when the process stopped get another go.
    sqlx::query("UPDATE jobs SET status = 'queued', updated_at = ? WHERE status = 'running'")
        .bind(now_millis())
        .execute(&ctx.db)
        .await?;
    check_ffmpeg(&ctx).await;
    tokio::spawn(worker(ctx.clone(), Lane::Fast));
    tokio::spawn(worker(ctx.clone(), Lane::Slow));
    tokio::spawn(worker(ctx.clone(), Lane::Ai));
    tokio::spawn(housekeeping(ctx));
    Ok(())
}

async fn check_ffmpeg(ctx: &Ctx) {
    match Command::new(&ctx.config.ffmpeg_bin).arg("-hide_banner").arg("-encoders").output().await {
        Ok(out) if String::from_utf8_lossy(&out.stdout).contains("libx264") => {}
        Ok(_) => tracing::warn!("ffmpeg has no libx264 encoder; background re-encodes will fail"),
        Err(e) => tracing::error!("ffmpeg not found ({}): {e}. Recordings can't be processed.", ctx.config.ffmpeg_bin),
    }
}

struct ClaimedJob {
    id: i64,
    video_id: String,
    kind: String,
    attempts: i64,
}

async fn claim(db: &SqlitePool, lane: Lane) -> sqlx::Result<Option<ClaimedJob>> {
    let now = now_millis();
    let row: Option<(i64, String, String, i64)> = sqlx::query_as(
        "UPDATE jobs SET status = 'running', attempts = attempts + 1, updated_at = ?1 \
         WHERE id = (SELECT id FROM jobs WHERE lane = ?2 AND status = 'queued' AND run_after <= ?1 ORDER BY id LIMIT 1) \
         RETURNING id, video_id, kind, attempts",
    )
    .bind(now)
    .bind(lane.as_str())
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(id, video_id, kind, attempts)| ClaimedJob { id, video_id, kind, attempts }))
}

async fn worker(ctx: Ctx, lane: Lane) {
    loop {
        match claim(&ctx.db, lane).await {
            Ok(Some(job)) => {
                let started = std::time::Instant::now();
                tracing::info!(job = job.id, kind = %job.kind, video = %job.video_id, "job started");
                let result = run(&ctx, &job).await;
                if let Err(e) = finish(&ctx, &job, result.as_ref().err()).await {
                    tracing::error!("could not record job result: {e}");
                }
                match result {
                    Ok(()) => tracing::info!(job = job.id, ms = started.elapsed().as_millis() as u64, "job done"),
                    Err(e) => tracing::warn!(job = job.id, attempt = job.attempts, "job failed: {e:#}"),
                }
            }
            Ok(None) => {
                // Sleep until a job is enqueued, or poll for delayed/retried jobs.
                let _ = tokio::time::timeout(Duration::from_secs(5), ctx.jobs.notify(lane).notified()).await;
            }
            Err(e) => {
                tracing::error!("job queue error: {e}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

async fn finish(ctx: &Ctx, job: &ClaimedJob, err: Option<&anyhow::Error>) -> sqlx::Result<()> {
    let now = now_millis();
    match err {
        None => {
            sqlx::query("UPDATE jobs SET status = 'done', last_error = NULL, updated_at = ? WHERE id = ?")
                .bind(now)
                .bind(job.id)
                .execute(&ctx.db)
                .await?;
        }
        Some(e) if job.attempts < MAX_ATTEMPTS && e.downcast_ref::<Permanent>().is_none() && e.downcast_ref::<ai::Fatal>().is_none() => {
            let retry_at = now + 10_000 * job.attempts;
            sqlx::query("UPDATE jobs SET status = 'queued', last_error = ?, run_after = ?, updated_at = ? WHERE id = ?")
                .bind(format!("{e:#}"))
                .bind(retry_at)
                .bind(now)
                .bind(job.id)
                .execute(&ctx.db)
                .await?;
        }
        Some(e) => {
            sqlx::query("UPDATE jobs SET status = 'failed', last_error = ?, updated_at = ? WHERE id = ?")
                .bind(format!("{e:#}"))
                .bind(now)
                .bind(job.id)
                .execute(&ctx.db)
                .await?;
            // Without finalize there's nothing to play. A failed re-encode is harmless:
            // the quick remux keeps playing.
            if job.kind == kind::FINALIZE {
                models::mark_failed(&ctx.db, &job.video_id, &format!("{e:#}")).await?;
            }
            if job.kind == kind::TRANSCRIBE || job.kind == kind::SUMMARIZE {
                let msg = match e.downcast_ref::<ai::Fatal>() {
                    Some(f) => f.0.clone(),
                    None => "The AI service couldn't be reached. Try again in a bit.".to_string(),
                };
                ai::set_status(&ctx.db, &job.video_id, ai::status::FAILED, Some(&msg)).await?;
            }
        }
    }
    Ok(())
}

async fn run(ctx: &Ctx, job: &ClaimedJob) -> anyhow::Result<()> {
    match job.kind.as_str() {
        kind::FINALIZE => finalize(ctx, &job.video_id).await,
        kind::TRANSCODE => transcode(ctx, &job.video_id).await,
        kind::CLEANUP => cleanup(ctx, &job.video_id).await,
        kind::TRANSCRIBE => transcribe(ctx, &job.video_id).await,
        kind::SUMMARIZE => summarize(ctx, &job.video_id).await,
        kind::CLEAN => clean_sound(ctx, &job.video_id).await,
        kind::RENDER => render(ctx, &job.video_id).await,
        other => anyhow::bail!("unknown job kind {other}"),
    }
}

/// Seconds after "stop": join chunks, remux into a seekable file, make a thumbnail.
async fn finalize(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let Some(video) = models::get_video(&ctx.db, id).await? else { return Ok(()) }; // deleted meanwhile
    if video.status == status::READY && video.playback_file.is_some() {
        return Ok(());
    }
    let ext = ext_for_mime(video.source_mime.as_deref().unwrap_or("video/webm"));
    let raw = ctx.storage.file_path(id, &format!("raw.{ext}"))?;
    if tokio::fs::metadata(&raw).await.is_err() {
        ctx.storage.assemble(id, video.chunk_count, ext).await?;
    }

    let source = probe(ctx, &raw).await?;
    if source.video().is_none() {
        return Err(Permanent(
            "The recording has no video. It was probably interrupted right after it started.".into(),
        )
        .into());
    }
    let vcodec = source.video().and_then(|s| s.codec_name.clone()).unwrap_or_default();
    // H.264 goes into MP4; VP8/VP9/AV1 stay in WebM. `-c copy` rewrites the container with a
    // proper duration and seek index, which raw MediaRecorder output lacks.
    let (play_name, mime, extra): (&str, &str, &[&str]) =
        if vcodec == "h264" { ("play.mp4", "video/mp4", &["-movflags", "+faststart"]) } else { ("play.webm", "video/webm", &[]) };
    let play = ctx.storage.file_path(id, play_name)?;
    let tmp = tmp_path(&play);
    let mut args: Vec<String> = ["-y", "-hide_banner", "-loglevel", "error", "-fflags", "+genpts", "-i"].map(String::from).to_vec();
    args.push(raw.to_string_lossy().into());
    args.extend(["-map", "0", "-c", "copy"].map(String::from));
    args.extend(extra.iter().map(|s| s.to_string()));
    args.extend(["-f".to_string(), if mime == "video/mp4" { "mp4" } else { "webm" }.to_string()]);
    args.push(tmp.to_string_lossy().into());
    ffmpeg(ctx, &args, Duration::from_secs(15 * 60)).await?;
    tokio::fs::rename(&tmp, &play).await?;

    let out = probe(ctx, &play).await?;
    let v = out.video();
    let size = tokio::fs::metadata(&play).await.ok().map(|m| m.len() as i64);
    let duration_ms = out.duration_ms().or(video.duration_ms);
    // Mark the overview pending before the video turns playable, so a page that sees the
    // video also sees the overview on its way.
    ai::reset(&ctx.db, id).await?;
    models::set_playback(
        &ctx.db,
        id,
        PlaybackUpdate {
            file: play_name,
            mime,
            duration_ms,
            width: v.and_then(|s| s.width),
            height: v.and_then(|s| s.height),
            size_bytes: size,
        },
    )
    .await?;

    media::create(&ctx.db, id, play_name, duration_ms).await?;

    // Thumbnail failures shouldn't fail the video.
    let at = duration_ms.map(|d| (d as f64 / 1000.0 / 2.0).min(1.0)).unwrap_or(0.0);
    if let Err(e) = make_thumbnail(ctx, id, &play, at).await {
        tracing::warn!(video = id, "thumbnail failed: {e:#}");
    }

    ctx.jobs.enqueue(&ctx.db, id, kind::TRANSCODE).await?;
    ctx.jobs.enqueue(&ctx.db, id, kind::TRANSCRIBE).await?;
    Ok(())
}

/// Speech to text. Deepgram gets the whole recording in one request; Workers AI Whisper gets
/// 5-minute pieces that are merged into one timeline. Writes captions.vtt as well.
async fn transcribe(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    use ai::status as s;
    use crate::config::Transcriber;
    let Some(video) = models::get_video(&ctx.db, id).await? else { return Ok(()) };
    let cfg = &ctx.config.ai;
    let Some(transcriber) = cfg.transcriber() else {
        let msg = "AI overview isn't set up yet. Add DEEPGRAM_API_KEY (or CF_ACCOUNT_ID and CF_API_TOKEN) for transcripts, and ANTHROPIC_API_KEY for summaries.";
        return ai::set_status(&ctx.db, id, s::UNAVAILABLE, Some(msg)).await.map_err(Into::into);
    };
    // Always the uncut recording: transcript times are on its timeline.
    let base = media::get(&ctx.db, id).await?.map(|m| m.base_file);
    let Some(file) = base.or(video.playback_file.clone()) else { anyhow::bail!("video isn't playable yet") };
    let source = ctx.storage.file_path(id, &file)?;
    if !probe(ctx, &source).await?.has_audio() {
        return ai::set_status(&ctx.db, id, s::UNAVAILABLE, Some("This recording has no audio.")).await.map_err(Into::into);
    }
    ai::set_status(&ctx.db, id, s::TRANSCRIBING, None).await?;

    let work = ctx.storage.root().join("tmp").join(format!("ai-{id}"));
    let _ = tokio::fs::remove_dir_all(&work).await;
    tokio::fs::create_dir_all(&work).await?;
    let result = async {
        // Mono 16 kHz MP3 at 32 kbps: ~14 MB per hour, plenty for speech recognition.
        let mut args: Vec<String> = vec![
            "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
            "-i".into(), source.to_string_lossy().into(),
            "-vn".into(), "-ac".into(), "1".into(), "-ar".into(), "16000".into(),
            "-c:a".into(), "libmp3lame".into(), "-b:a".into(), "32k".into(),
        ];
        match transcriber {
            Transcriber::Deepgram => {
                let out = work.join("audio.mp3");
                args.extend(["-f".into(), "mp3".into(), out.to_string_lossy().into()]);
                ffmpeg(ctx, &args, Duration::from_secs(30 * 60)).await?;
                ai::transcribe_deepgram(cfg, tokio::fs::read(&out).await?).await
            }
            Transcriber::WorkersAi => {
                args.extend([
                    "-f".into(), "segment".into(), "-segment_time".into(), ai::AUDIO_CHUNK_SECS.to_string(),
                    "-reset_timestamps".into(), "1".into(), work.join("audio_%03d.mp3").to_string_lossy().into(),
                ]);
                ffmpeg(ctx, &args, Duration::from_secs(30 * 60)).await?;
                let mut pieces = Vec::new();
                let mut dir = tokio::fs::read_dir(&work).await?;
                while let Some(entry) = dir.next_entry().await? {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if let Some(n) = name.strip_prefix("audio_").and_then(|n| n.strip_suffix(".mp3")).and_then(|n| n.parse::<usize>().ok()) {
                        pieces.push((n, entry.path()));
                    }
                }
                pieces.sort();
                let mut results = Vec::new();
                for (index, path) in pieces {
                    let bytes = tokio::fs::read(&path).await?;
                    results.push((index, ai::transcribe_chunk(cfg, &bytes).await?));
                }
                anyhow::Ok(ai::merge_segments(&results))
            }
        }
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&work).await;
    let (segments, language) = result?;

    if segments.is_empty() {
        return ai::set_status(&ctx.db, id, s::UNAVAILABLE, Some("No speech was detected in this recording.")).await.map_err(Into::into);
    }
    ai::save_transcript(&ctx.db, id, &segments, language.as_deref()).await?;
    let vtt = ctx.storage.file_path(id, "captions.vtt")?;
    tokio::fs::write(&vtt, ai::to_vtt(&segments)).await?;
    if let Some(m) = media::get(&ctx.db, id).await? {
        let applied = m.applied_cuts();
        if !applied.is_empty() {
            let file = write_edited_captions(ctx, id, &applied, segments.clone()).await?;
            media::set_captions(&ctx.db, id, Some(&file)).await?;
        }
    }
    tracing::info!(video = id, provider = ?transcriber, lines = segments.len(), language = ?language, "transcribed");

    if cfg.can_summarize() {
        ai::set_status(&ctx.db, id, s::SUMMARIZING, None).await?;
        ctx.jobs.enqueue(&ctx.db, id, kind::SUMMARIZE).await?;
    } else {
        ai::set_status(&ctx.db, id, s::READY, Some("Transcript only: add ANTHROPIC_API_KEY for summaries and chapters.")).await?;
    }
    Ok(())
}

/// Transcript → Claude → summary, chapters, action items, suggested title.
async fn summarize(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let Some(video) = models::get_video(&ctx.db, id).await? else { return Ok(()) };
    let Some(row) = ai::get(&ctx.db, id).await? else { return Ok(()) };
    let segments = row.transcript();
    if segments.is_empty() {
        anyhow::bail!("no transcript to summarize");
    }
    let cfg = &ctx.config.ai;
    let overview = ai::summarize(cfg, &video.title, video.duration_ms, &segments).await?;
    tracing::info!(
        video = id, model = %cfg.summary_model, input_tokens = ?overview.input_tokens,
        output_tokens = ?overview.output_tokens, chapters = overview.chapters.len(), "summarized"
    );
    ai::save_overview(&ctx.db, id, &overview, &cfg.summary_model).await?;
    Ok(())
}

async fn make_thumbnail(ctx: &Ctx, id: &str, source: &Path, at_secs: f64) -> anyhow::Result<()> {
    let thumb = ctx.storage.file_path(id, "thumb.jpg")?;
    let tmp = tmp_path(&thumb);
    let args: Vec<String> = vec![
        "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
        "-ss".into(), format!("{at_secs:.2}"),
        "-i".into(), source.to_string_lossy().into(),
        "-frames:v".into(), "1".into(),
        "-vf".into(), "scale='min(1280,iw)':-2".into(),
        "-q:v".into(), "3".into(),
        "-f".into(), "image2".into(),
        tmp.to_string_lossy().into(),
    ];
    ffmpeg(ctx, &args, Duration::from_secs(120)).await?;
    tokio::fs::rename(&tmp, &thumb).await?;
    models::set_thumbnail(&ctx.db, id, "thumb.jpg").await?;
    Ok(())
}

/// Background: re-encode to H.264/AAC MP4 (plays everywhere, usually much smaller).
async fn transcode(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let Some(video) = models::get_video(&ctx.db, id).await? else { return Ok(()) };
    let Some(current) = video.playback_file.clone() else { anyhow::bail!("nothing to transcode yet") };
    if current == "video.mp4" {
        return Ok(());
    }
    let src = ctx.storage.file_path(id, &current)?;
    let dst = ctx.storage.file_path(id, "video.mp4")?;
    let tmp = tmp_path(&dst);
    let args: Vec<String> = vec![
        "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
        "-i".into(), src.to_string_lossy().into(),
        "-map".into(), "0:v:0".into(), "-map".into(), "0:a:0?".into(),
        "-c:v".into(), "libx264".into(),
        "-preset".into(), ctx.config.transcode_preset.clone(),
        "-crf".into(), ctx.config.transcode_crf.to_string(),
        "-pix_fmt".into(), "yuv420p".into(),
        "-vf".into(), "scale='trunc(min(2560,iw)/2)*2':-2".into(),
        "-c:a".into(), "aac".into(), "-b:a".into(), "128k".into(),
        "-movflags".into(), "+faststart".into(),
        "-max_muxing_queue_size".into(), "1024".into(),
        "-f".into(), "mp4".into(),
        tmp.to_string_lossy().into(),
    ];
    ffmpeg(ctx, &args, Duration::from_secs(4 * 3600)).await?;
    tokio::fs::rename(&tmp, &dst).await?;

    // The video may have been deleted while we were encoding.
    if models::get_video(&ctx.db, id).await?.is_none() {
        let _ = ctx.storage.delete_video(id).await;
        return Ok(());
    }
    let out = probe(ctx, &dst).await?;
    let v = out.video();
    models::set_playback(
        &ctx.db,
        id,
        PlaybackUpdate {
            file: "video.mp4",
            mime: "video/mp4",
            duration_ms: out.duration_ms(),
            width: v.and_then(|s| s.width),
            height: v.and_then(|s| s.height),
            size_bytes: tokio::fs::metadata(&dst).await.ok().map(|m| m.len() as i64),
        },
    )
    .await?;
    media::create(&ctx.db, id, "video.mp4", out.duration_ms()).await?;
    ctx.jobs.enqueue(&ctx.db, id, kind::CLEAN).await?;
    ctx.jobs.enqueue_at(&ctx.db, id, kind::CLEANUP, now_millis() + CLEANUP_DELAY_MS).await?;
    Ok(())
}

/// "Clean sound": keeps a copy of the original sound, then makes a cleaned version (background
/// noise removed, volume evened out). The render job puts whichever the owner wants in the video.
async fn clean_sound(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let Some(m) = media::get(&ctx.db, id).await? else { return Ok(()) };
    if !m.is_final_base() || m.clean_state == clean::READY {
        return Ok(());
    }
    let base = ctx.storage.file_path(id, &m.base_file)?;
    if !denoise::available() || !probe(ctx, &base).await?.has_audio() {
        media::set_clean(&ctx.db, id, clean::NONE, None, None, None).await?;
        return Ok(());
    }
    match make_clean_audio(ctx, id, &base).await {
        Ok(peaks) => {
            media::set_clean(&ctx.db, id, clean::READY, Some("audio.orig.m4a"), Some("audio.clean.m4a"), Some(&peaks)).await?;
            ctx.jobs.enqueue(&ctx.db, id, kind::RENDER).await?;
        }
        Err(e) => {
            // The video plays fine with its original sound; don't retry a long CPU job.
            tracing::warn!(video = id, "clean sound failed: {e:#}");
            media::set_clean(&ctx.db, id, clean::FAILED, None, None, None).await?;
        }
    }
    Ok(())
}

async fn make_clean_audio(ctx: &Ctx, id: &str, base: &Path) -> anyhow::Result<Vec<u8>> {
    let orig = ctx.storage.file_path(id, "audio.orig.m4a")?;
    let tmp = tmp_path(&orig);
    let args: Vec<String> = vec![
        "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
        "-i".into(), base.to_string_lossy().into(),
        "-map".into(), "0:a:0".into(), "-vn".into(), "-c:a".into(), "copy".into(),
        "-movflags".into(), "+faststart".into(), "-f".into(), "mp4".into(), tmp.to_string_lossy().into(),
    ];
    ffmpeg(ctx, &args, Duration::from_secs(30 * 60)).await?;
    tokio::fs::rename(&tmp, &orig).await?;

    let cleaned = ctx.storage.file_path(id, "audio.clean.m4a")?;
    let tmp = tmp_path(&cleaned);
    let bin = ctx.config.ffmpeg_bin.clone();
    let (src, out) = (base.to_path_buf(), tmp.clone());
    // ffmpeg decodes to raw samples → the model cleans them → ffmpeg evens out the volume and
    // encodes AAC. Streams through pipes, so even long recordings need little memory or disk.
    let peaks = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        use std::process::{Command, Stdio};
        let mut decode = Command::new(&bin)
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&src)
            .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut encode = Command::new(&bin)
            .args(["-y", "-hide_banner", "-loglevel", "error", "-f", "f32le", "-ar", "48000", "-ac", "1", "-i", "-"])
            .args(["-af", "highpass=f=70,loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000"])
            .args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart", "-f", "mp4"])
            .arg(&out)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let result = denoise::clean_stream(decode.stdout.take().expect("piped"), encode.stdin.take().expect("piped"));
        if result.is_err() {
            let _ = decode.kill();
            let _ = encode.kill();
        }
        let (d, e) = (decode.wait()?, encode.wait()?);
        let peaks = result?;
        anyhow::ensure!(d.success() && e.success(), "ffmpeg failed while cleaning the sound ({d}, {e})");
        Ok(peaks)
    })
    .await??;
    tokio::fs::rename(&tmp, &cleaned).await?;
    Ok(peaks)
}

/// Makes the shared video match the owner's choices: the sound (clean or original) and the
/// edits. The uncut recording is kept, so any edit can be undone later.
async fn render(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let Some(video) = models::get_video(&ctx.db, id).await? else { return Ok(()) };
    let Some(m) = media::get(&ctx.db, id).await? else { return Ok(()) };
    if !m.is_final_base() {
        return Ok(()); // the background re-encode finishes first, then this runs again
    }
    let (rev, cuts, applied) = (m.rev, m.cuts(), m.applied_cuts());
    let want_audio = m.wanted_audio();
    let up_to_date = m.base_audio == want_audio
        && cuts == applied
        && (!cuts.is_empty() || video.playback_file.as_deref() == Some(m.base_file.as_str()));
    if up_to_date {
        return Ok(());
    }
    let result = async {
        // 1. Swap the sound in the uncut recording (a quick copy, no re-encode).
        let mut base = m.base_file.clone();
        let mut base_duration = m.base_duration_ms;
        if m.base_audio != want_audio {
            let audio = if want_audio == "clean" { m.clean_audio.clone() } else { m.original_audio.clone() };
            if let Some(audio) = audio {
                let name = format!("video-{}.mp4", now_millis());
                let dst = ctx.storage.file_path(id, &name)?;
                let tmp = tmp_path(&dst);
                let args: Vec<String> = vec![
                    "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
                    "-i".into(), ctx.storage.file_path(id, &base)?.to_string_lossy().into(),
                    "-i".into(), ctx.storage.file_path(id, &audio)?.to_string_lossy().into(),
                    "-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into(), "-c".into(), "copy".into(),
                    "-movflags".into(), "+faststart".into(), "-f".into(), "mp4".into(), tmp.to_string_lossy().into(),
                ];
                ffmpeg(ctx, &args, Duration::from_secs(30 * 60)).await?;
                tokio::fs::rename(&tmp, &dst).await?;
                base_duration = probe(ctx, &dst).await?.duration_ms().or(base_duration);
                media::set_base(&ctx.db, id, &name, want_audio, base_duration).await?;
                base = name;
            }
        }
        // 2. Cut out the removed parts (re-encodes), or share the uncut recording as is.
        let duration = base_duration.or(video.duration_ms).unwrap_or(0);
        let file = if cuts.is_empty() { base.clone() } else { cut_video(ctx, id, &base, &cuts, duration).await? };
        let path = ctx.storage.file_path(id, &file)?;
        let out = probe(ctx, &path).await?;
        let v = out.video();
        let captions = match (cuts.is_empty(), ai::get(&ctx.db, id).await?) {
            (false, Some(row)) if row.transcript_json.is_some() => {
                Some(write_edited_captions(ctx, id, &cuts, row.transcript()).await?)
            }
            _ => None,
        };
        let playback = PlaybackUpdate {
            file: &file,
            mime: "video/mp4",
            duration_ms: out.duration_ms(),
            width: v.and_then(|s| s.width),
            height: v.and_then(|s| s.height),
            size_bytes: tokio::fs::metadata(&path).await.ok().map(|m| m.len() as i64),
        };
        media::apply(&ctx.db, id, &applied, &cuts, rev, playback, captions.as_deref()).await?;
        if cuts != applied {
            let at = out.duration_ms().map(|d| (d as f64 / 1000.0 / 2.0).min(1.0)).unwrap_or(0.0);
            if let Err(e) = make_thumbnail(ctx, id, &path, at).await {
                tracing::warn!(video = id, "thumbnail failed: {e:#}");
            }
        }
        anyhow::Ok(())
    }
    .await;
    if let Err(e) = result {
        tracing::warn!(video = id, "render failed: {e:#}");
        media::set_render_error(&ctx.db, id, "Your edits couldn't be saved into the video. Try saving again.").await?;
        return Err(Permanent(format!("{e:#}")).into());
    }
    // Saved again while this ran: go again with the newest edits.
    if media::get(&ctx.db, id).await?.is_some_and(|now| now.rev != rev || now.clean_sound != m.clean_sound) {
        ctx.jobs.enqueue(&ctx.db, id, kind::RENDER).await?;
    }
    ctx.jobs.enqueue_at(&ctx.db, id, kind::CLEANUP, now_millis() + CLEANUP_DELAY_MS).await?;
    Ok(())
}

/// The ffmpeg filter that keeps `kept` parts (ms) of input 0 and joins them.
pub fn cut_filter(kept: &[(i64, i64)], with_audio: bool) -> String {
    let secs = |ms: i64| format!("{:.3}", ms as f64 / 1000.0);
    let mut graph = String::new();
    let mut joins = String::new();
    for (i, &(a, b)) in kept.iter().enumerate() {
        graph.push_str(&format!("[0:v:0]trim=start={}:end={},setpts=PTS-STARTPTS[v{i}];", secs(a), secs(b)));
        joins.push_str(&format!("[v{i}]"));
        if with_audio {
            graph.push_str(&format!("[0:a:0]atrim=start={}:end={},asetpts=PTS-STARTPTS[a{i}];", secs(a), secs(b)));
            joins.push_str(&format!("[a{i}]"));
        }
    }
    graph.push_str(&format!("{joins}concat=n={}:v=1:a={}[v]{}", kept.len(), u8::from(with_audio), if with_audio { "[a]" } else { "" }));
    graph
}

async fn cut_video(ctx: &Ctx, id: &str, base: &str, cuts: &Cuts, duration_ms: i64) -> anyhow::Result<String> {
    let src = ctx.storage.file_path(id, base)?;
    let with_audio = probe(ctx, &src).await?.has_audio();
    let kept = cuts.kept(duration_ms);
    anyhow::ensure!(!kept.is_empty(), "nothing left after the edits");
    let name = format!("cut-{}.mp4", now_millis());
    let dst = ctx.storage.file_path(id, &name)?;
    let tmp = tmp_path(&dst);
    let mut args: Vec<String> = vec![
        "-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
        "-i".into(), src.to_string_lossy().into(),
        "-filter_complex".into(), cut_filter(&kept, with_audio),
        "-map".into(), "[v]".into(),
    ];
    if with_audio {
        args.extend(["-map".into(), "[a]".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "128k".into()]);
    }
    args.extend([
        "-c:v".into(), "libx264".into(),
        "-preset".into(), ctx.config.transcode_preset.clone(),
        "-crf".into(), ctx.config.transcode_crf.to_string(),
        "-pix_fmt".into(), "yuv420p".into(),
        "-movflags".into(), "+faststart".into(),
        "-max_muxing_queue_size".into(), "1024".into(),
        "-f".into(), "mp4".into(), tmp.to_string_lossy().into(),
    ]);
    ffmpeg(ctx, &args, Duration::from_secs(4 * 3600)).await?;
    tokio::fs::rename(&tmp, &dst).await?;
    Ok(name)
}

async fn write_edited_captions(ctx: &Ctx, id: &str, cuts: &Cuts, segments: Vec<ai::Segment>) -> anyhow::Result<String> {
    let name = format!("captions-{}.vtt", now_millis());
    tokio::fs::write(ctx.storage.file_path(id, &name)?, ai::to_vtt(&cuts.map_segments(segments))).await?;
    Ok(name)
}

/// Removes intermediate files once the final MP4 is in place, and files earlier edits replaced.
/// Runs an hour later so people who were mid-way through watching an older file can finish.
async fn cleanup(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let Some(video) = models::get_video(&ctx.db, id).await? else { return Ok(()) };
    let Some(playback) = video.playback_file.clone() else { return Ok(()) };
    if playback.starts_with("play.") {
        return Ok(());
    }
    let m = media::get(&ctx.db, id).await?;
    let base = m.as_ref().map(|m| m.base_file.clone()).unwrap_or_else(|| playback.clone());
    if base.starts_with("play.") {
        return Ok(());
    }
    let captions = m.as_ref().and_then(|m| m.captions_file.clone());
    let keep = |name: &str| name == playback || name == base || Some(name) == captions.as_deref();
    for f in ["raw.webm", "raw.mp4", "play.webm", "play.mp4"] {
        ctx.storage.remove_file(id, f).await;
    }
    let mut dir = tokio::fs::read_dir(ctx.storage.video_dir(id)?).await?;
    while let Some(entry) = dir.next_entry().await? {
        let name = entry.file_name().to_string_lossy().to_string();
        let replaced = (name == "video.mp4" || (name.starts_with("video-") || name.starts_with("cut-")) && name.ends_with(".mp4"))
            || (name.starts_with("captions-") && name.ends_with(".vtt"));
        if replaced && !keep(&name) {
            ctx.storage.remove_file(id, &name).await;
        }
    }
    Ok(())
}

fn tmp_path(p: &Path) -> std::path::PathBuf {
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    p.with_file_name(format!(".{name}.partial"))
}

async fn ffmpeg(ctx: &Ctx, args: &[String], timeout: Duration) -> anyhow::Result<()> {
    run_tool(&ctx.config.ffmpeg_bin, args, timeout).await.map(|_| ())
}

async fn run_tool(bin: &str, args: &[String], timeout: Duration) -> anyhow::Result<Vec<u8>> {
    let child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| anyhow::anyhow!("could not start {bin}: {e}"))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("{bin} timed out after {timeout:?}"))??;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("{bin} failed ({}): {}", out.status, stderr.trim().chars().take(1500).collect::<String>());
    }
    Ok(out.stdout)
}

#[derive(Debug, Deserialize)]
struct Probe {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    format: Option<ProbeFormat>,
}

#[derive(Debug, Deserialize)]
struct ProbeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ProbeFormat {
    duration: Option<String>,
}

impl Probe {
    fn video(&self) -> Option<&ProbeStream> {
        self.streams.iter().find(|s| s.codec_type.as_deref() == Some("video"))
    }
    fn has_audio(&self) -> bool {
        self.streams.iter().any(|s| s.codec_type.as_deref() == Some("audio"))
    }
    fn duration_ms(&self) -> Option<i64> {
        let secs: f64 = self.format.as_ref()?.duration.as_ref()?.parse().ok()?;
        (secs.is_finite() && secs > 0.0).then(|| (secs * 1000.0).round() as i64)
    }
}

async fn probe(ctx: &Ctx, file: &Path) -> anyhow::Result<Probe> {
    let args: Vec<String> = vec![
        "-v".into(), "error".into(), "-print_format".into(), "json".into(),
        "-show_format".into(), "-show_streams".into(), file.to_string_lossy().into(),
    ];
    let out = run_tool(&ctx.config.ffprobe_bin, &args, Duration::from_secs(60)).await?;
    Ok(serde_json::from_slice(&out)?)
}

/// Hourly: consistent DB copy for backups, and a warning when the disk is filling up.
async fn housekeeping(ctx: Ctx) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    let mut tick = tokio::time::interval(Duration::from_secs(3600));
    let mut last_alert: Option<std::time::Instant> = None;
    loop {
        tick.tick().await;
        let dest = ctx.storage.backup_dir().join("reel.sqlite");
        match db::snapshot(&ctx.db, &dest).await {
            Ok(()) => tracing::info!("database snapshot written to {}", dest.display()),
            Err(e) => tracing::error!("database snapshot failed: {e:#}"),
        }
        if let Err(e) = crate::sessions::purge_expired(&ctx.db).await {
            tracing::error!("session cleanup failed: {e:#}");
        }
        if let Err(e) = purge_abandoned(&ctx).await {
            tracing::error!("cleanup of abandoned recordings failed: {e:#}");
        }
        if let Some(usage) = disk_usage(ctx.storage.root()) {
            if usage.used_fraction() >= 0.8 {
                let msg = format!(
                    "Gigaleads Share: disk is {:.0}% full ({} GB free). Time to add storage.",
                    usage.used_fraction() * 100.0,
                    usage.free_bytes / 1_000_000_000
                );
                tracing::warn!("{msg}");
                // At most one chat alert a day.
                if last_alert.is_none_or(|t| t.elapsed() > Duration::from_secs(24 * 3600)) {
                    if let Some(url) = &ctx.config.alert_webhook_url {
                        send_alert(url, &msg).await;
                        last_alert = Some(std::time::Instant::now());
                    }
                }
            }
        }
    }
}

/// Recordings that were started but never finished (and not recovered by the browser within a
/// week) only take up disk space. They never appear in the library.
const ABANDONED_AFTER_MS: i64 = 7 * 24 * 3600 * 1000;

async fn purge_abandoned(ctx: &Ctx) -> anyhow::Result<()> {
    let ids: Vec<(String,)> = sqlx::query_as("SELECT id FROM videos WHERE status = ? AND updated_at < ?")
        .bind(status::RECORDING)
        .bind(now_millis() - ABANDONED_AFTER_MS)
        .fetch_all(&ctx.db)
        .await?;
    for (id,) in ids {
        models::delete_video(&ctx.db, &id).await?;
        ctx.storage.delete_video(&id).await?;
        tracing::info!(video = %id, "removed abandoned recording");
    }
    Ok(())
}

/// Posts `{"text": ...}`, the format Google Chat and Slack incoming webhooks accept.
async fn send_alert(url: &str, text: &str) {
    let res = reqwest::Client::new()
        .post(url)
        .timeout(Duration::from_secs(10))
        .json(&serde_json::json!({ "text": text }))
        .send()
        .await
        .and_then(|r| r.error_for_status());
    if let Err(e) = res {
        tracing::error!("alert webhook failed: {e}");
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct DiskUsage {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

impl DiskUsage {
    pub fn used_fraction(&self) -> f64 {
        if self.total_bytes == 0 { 0.0 } else { 1.0 - self.free_bytes as f64 / self.total_bytes as f64 }
    }
}

/// Free/total space on the filesystem holding `path`.
pub fn disk_usage(path: &Path) -> Option<DiskUsage> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `s` is a properly sized out-parameter.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let frsize = s.f_frsize as u64;
    Some(DiskUsage { total_bytes: s.f_blocks as u64 * frsize, free_bytes: s.f_bavail as u64 * frsize })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_parses_ffprobe_json() {
        let p: Probe = serde_json::from_str(
            r#"{"streams":[{"codec_type":"audio","codec_name":"opus"},{"codec_type":"video","codec_name":"vp9","width":1920,"height":1080}],
                "format":{"duration":"12.345000"}}"#,
        )
        .unwrap();
        assert_eq!(p.video().unwrap().codec_name.as_deref(), Some("vp9"));
        assert_eq!(p.duration_ms(), Some(12345));
        let p: Probe = serde_json::from_str(r#"{"streams":[],"format":{"duration":"N/A"}}"#).unwrap();
        assert_eq!(p.duration_ms(), None);
    }

    #[test]
    fn builds_cut_filter() {
        assert_eq!(
            cut_filter(&[(0, 1500), (4000, 6000)], true),
            "[0:v:0]trim=start=0.000:end=1.500,setpts=PTS-STARTPTS[v0];[0:a:0]atrim=start=0.000:end=1.500,asetpts=PTS-STARTPTS[a0];\
             [0:v:0]trim=start=4.000:end=6.000,setpts=PTS-STARTPTS[v1];[0:a:0]atrim=start=4.000:end=6.000,asetpts=PTS-STARTPTS[a1];\
             [v0][a0][v1][a1]concat=n=2:v=1:a=1[v][a]"
        );
        assert_eq!(cut_filter(&[(0, 1000)], false), "[0:v:0]trim=start=0.000:end=1.000,setpts=PTS-STARTPTS[v0];[v0]concat=n=1:v=1:a=0[v]");
    }

    #[test]
    fn disk_usage_works() {
        let u = disk_usage(Path::new("/")).unwrap();
        assert!(u.total_bytes > 0 && u.free_bytes <= u.total_bytes);
    }
}
