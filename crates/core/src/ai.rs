//! AI overview: transcript via Cloudflare Workers AI (Whisper) and summary, chapters and
//! action items via Claude (Messages API over plain HTTP; there is no official Rust SDK).

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::{config::AiConfig, now_millis};

pub mod status {
    pub const PENDING: &str = "pending";
    pub const TRANSCRIBING: &str = "transcribing";
    pub const SUMMARIZING: &str = "summarizing";
    pub const READY: &str = "ready";
    pub const FAILED: &str = "failed";
    /// Nothing to do: no audio, no speech, or AI isn't configured. `message` says which.
    pub const UNAVAILABLE: &str = "unavailable";
}

/// Length of each audio piece sent to Whisper.
pub const AUDIO_CHUNK_SECS: u32 = 300;
const ANTHROPIC_VERSION: &str = "2026-10-21";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    #[serde(rename = "s")]
    pub start_ms: i64,
    #[serde(rename = "e")]
    pub end_ms: i64,
    #[serde(rename = "t")]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub start_ms: i64,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Overview {
    pub summary: String,
    pub chapters: Vec<Chapter>,
    pub action_items: Vec<String>,
    pub suggested_title: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

/// A failure that retrying won't fix (bad credentials, refusal, invalid input).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Fatal(pub String);

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(180)).build().expect("reqwest client")
}

// ---------------------------------------------------------------- Whisper

#[derive(Debug, Deserialize)]
struct WorkersAiEnvelope {
    #[serde(default)]
    success: bool,
    result: Option<WhisperResult>,
    #[serde(default)]
    errors: Vec<Value>,
}

#[derive(Debug, Deserialize)]
pub struct WhisperResult {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub segments: Vec<WhisperSegment>,
    pub transcription_info: Option<WhisperInfo>,
}

#[derive(Debug, Deserialize)]
pub struct WhisperSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct WhisperInfo {
    pub language: Option<String>,
}

/// Transcribes one audio file (MP3). Times in the result are relative to this file.
pub async fn transcribe_chunk(cfg: &AiConfig, audio: &[u8]) -> anyhow::Result<WhisperResult> {
    use base64::Engine;
    let (Some(account), Some(token)) = (&cfg.cf_account_id, &cfg.cf_api_token) else {
        return Err(Fatal("transcription isn't configured".into()).into());
    };
    let url = format!("{}/accounts/{account}/ai/run/{}", cfg.workers_ai_base_url, cfg.whisper_model);
    let body = json!({
        "audio": base64::engine::general_purpose::STANDARD.encode(audio),
        "task": "transcribe",
        // Screen recordings have long silences; VAD stops Whisper inventing words in them.
        "vad_filter": true,
    });
    let res = http().post(url).bearer_auth(token).json(&body).send().await?;
    let code = res.status();
    let text = res.text().await?;
    if code == reqwest::StatusCode::UNAUTHORIZED || code == reqwest::StatusCode::FORBIDDEN {
        return Err(Fatal(format!("Cloudflare rejected the API token ({code}). Check CF_API_TOKEN and CF_ACCOUNT_ID.")).into());
    }
    if !code.is_success() {
        anyhow::bail!("Workers AI returned {code}: {}", text.chars().take(500).collect::<String>());
    }
    let env: WorkersAiEnvelope = serde_json::from_str(&text)?;
    match env.result {
        Some(r) if env.success || env.errors.is_empty() => Ok(r),
        _ => anyhow::bail!("Workers AI error: {:?}", env.errors),
    }
}

/// Joins per-chunk results into one timeline. `chunk_index` × AUDIO_CHUNK_SECS is the offset.
pub fn merge_segments(chunks: &[(usize, WhisperResult)]) -> (Vec<Segment>, Option<String>) {
    let mut out = Vec::new();
    let mut language = None;
    for (index, r) in chunks {
        let offset_ms = *index as i64 * AUDIO_CHUNK_SECS as i64 * 1000;
        if language.is_none() {
            language = r.transcription_info.as_ref().and_then(|i| i.language.clone());
        }
        if r.segments.is_empty() && !r.text.trim().is_empty() {
            out.push(Segment { start_ms: offset_ms, end_ms: offset_ms, text: r.text.trim().to_string() });
            continue;
        }
        for s in &r.segments {
            let text = s.text.trim();
            if text.is_empty() {
                continue;
            }
            out.push(Segment {
                start_ms: offset_ms + (s.start * 1000.0).round() as i64,
                end_ms: offset_ms + (s.end * 1000.0).round() as i64,
                text: text.to_string(),
            });
        }
    }
    out.sort_by_key(|s| s.start_ms);
    (join_fragments(out), language)
}

fn vtt_time(ms: i64) -> String {
    let ms = ms.max(0);
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

/// WebVTT captions for the player.
pub fn to_vtt(segments: &[Segment]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for (i, s) in segments.iter().enumerate() {
        let end = if s.end_ms > s.start_ms { s.end_ms } else { segments.get(i + 1).map_or(s.start_ms + 3000, |n| n.start_ms) };
        out.push_str(&format!("{} --> {}\n{}\n\n", vtt_time(s.start_ms), vtt_time(end), s.text.replace("-->", "→")));
    }
    out
}

/// "[1:05] text" lines for the prompt.
pub fn transcript_for_prompt(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|s| {
            let t = s.start_ms / 1000;
            format!("[{}:{:02}] {}", t / 60, t % 60, s.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Longest transcript line built by joining fragments (also one caption cue).
pub const MAX_LINE_CHARS: usize = 125;
/// Pieces further apart than this stay separate lines.
const MAX_JOIN_GAP_MS: i64 = 1500;

/// Speech recognizers split at short pauses, which gives fragments like "the first, spacewalk,"
/// or "And,". Join each piece onto the previous line while that line hasn't finished a sentence,
/// the pause between them is short and the result stays under MAX_LINE_CHARS.
pub fn join_fragments(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for s in segments {
        if let Some(last) = out.last_mut() {
            let ends_sentence = last.text.trim_end().trim_end_matches(['"', '\'', '”', '’', ')']).ends_with(['.', '!', '?', '…']);
            let gap = s.start_ms - last.end_ms.max(last.start_ms);
            let fits = last.text.chars().count() + 1 + s.text.chars().count() <= MAX_LINE_CHARS;
            if !ends_sentence && gap <= MAX_JOIN_GAP_MS && fits {
                last.text.push(' ');
                last.text.push_str(&s.text);
                last.end_ms = last.end_ms.max(s.end_ms);
                continue;
            }
        }
        out.push(s);
    }
    out
}

// ---------------------------------------------------------------- Deepgram

pub fn deepgram_url(cfg: &AiConfig) -> String {
    let mut q = vec![
        format!("model={}", cfg.deepgram_model),
        "smart_format=true".into(),
        "punctuate=true".into(),
        "utterances=true".into(),
    ];
    match &cfg.deepgram_language {
        Some(lang) => q.push(format!("language={lang}")),
        // One language per video, detected automatically (single-language pricing).
        None => q.push("detect_language=true".into()),
    }
    format!("{}/v1/listen?{}", cfg.deepgram_base_url, q.join("&"))
}

/// Transcribes the whole recording in one request (Deepgram takes files up to 2 GB).
pub async fn transcribe_deepgram(cfg: &AiConfig, audio: Vec<u8>) -> anyhow::Result<(Vec<Segment>, Option<String>)> {
    let Some(key) = &cfg.deepgram_api_key else { return Err(Fatal("Deepgram isn't configured".into()).into()) };
    let res = reqwest::Client::builder()
        .timeout(Duration::from_secs(15 * 60))
        .build()?
        .post(deepgram_url(cfg))
        .header("authorization", format!("Token {key}"))
        .header("content-type", "audio/mpeg")
        .body(audio)
        .send()
        .await?;
    let code = res.status();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    let detail = body["err_msg"].as_str().or(body["message"].as_str()).unwrap_or("unknown error").to_string();
    match code.as_u16() {
        200..=299 => {}
        401 | 403 => return Err(Fatal("Deepgram rejected the API key. Check DEEPGRAM_API_KEY.".into()).into()),
        402 => return Err(Fatal("The Deepgram account is out of credit.".into()).into()),
        400 | 413 | 415 => return Err(Fatal(format!("Deepgram couldn't process the audio: {detail}")).into()),
        _ => anyhow::bail!("Deepgram returned {code}: {detail}"),
    }
    let (segments, language) = parse_deepgram(&body);
    let language = language.or_else(|| cfg.deepgram_language.clone().filter(|l| l != "multi"));
    Ok((segments, language))
}

/// Segments from `results.utterances`, falling back to paragraph sentences, then the plain transcript.
pub fn parse_deepgram(v: &Value) -> (Vec<Segment>, Option<String>) {
    let channel = &v["results"]["channels"][0];
    let alt = &channel["alternatives"][0];
    let language = channel["detected_language"]
        .as_str()
        .or_else(|| alt["languages"][0].as_str())
        .map(|l| l.split('-').next().unwrap_or(l).to_lowercase());
    let ms = |x: &Value| (x.as_f64().unwrap_or(0.0) * 1000.0).round() as i64;
    let mut out: Vec<Segment> = v["results"]["utterances"]
        .as_array()
        .map(|us| {
            us.iter()
                .filter_map(|u| {
                    let text = u["transcript"].as_str()?.trim();
                    (!text.is_empty()).then(|| Segment { start_ms: ms(&u["start"]), end_ms: ms(&u["end"]), text: text.into() })
                })
                .collect()
        })
        .unwrap_or_default();
    if out.is_empty() {
        if let Some(paras) = alt["paragraphs"]["paragraphs"].as_array() {
            for p in paras {
                for s in p["sentences"].as_array().into_iter().flatten() {
                    if let Some(text) = s["text"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                        out.push(Segment { start_ms: ms(&s["start"]), end_ms: ms(&s["end"]), text: text.into() });
                    }
                }
            }
        }
    }
    if out.is_empty() {
        if let Some(text) = alt["transcript"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
            out.push(Segment { start_ms: 0, end_ms: ms(&v["metadata"]["duration"]), text: text.into() });
        }
    }
    out.sort_by_key(|s| s.start_ms);
    (join_fragments(out), language)
}

// ---------------------------------------------------------------- Claude

const SYSTEM_PROMPT: &str = "You write the AI overview shown next to a screen recording in a team video-messaging app. \
You receive the video's title, its length and a timestamped transcript.\n\
Write in the same language as the transcript.\n\
- summary: 2-4 sentences that tell a busy teammate what the video covers and anything they need to know or do. \
Be specific; don't start with phrases like \"In this video\".\n\
- chapters: for videos longer than about a minute, 2-8 chapters at the points where the topic changes. \
start_seconds must come from the transcript timestamps and the first chapter starts at 0. Titles are short (max 6 words). \
Use an empty list for very short videos.\n\
- action_items: concrete requests or next steps for the viewer, each a short imperative sentence. Empty list if there are none.\n\
- suggested_title: a specific title of at most 8 words, without quotes or trailing punctuation.\n\
Only use what is in the transcript; don't invent details.";

/// JSON schema for structured output (every object needs additionalProperties: false).
pub fn overview_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string" },
            "chapters": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "start_seconds": { "type": "number" },
                        "title": { "type": "string" }
                    },
                    "required": ["start_seconds", "title"],
                    "additionalProperties": false
                }
            },
            "action_items": { "type": "array", "items": { "type": "string" } },
            "suggested_title": { "type": "string" }
        },
        "required": ["summary", "chapters", "action_items", "suggested_title"],
        "additionalProperties": false
    })
}

pub fn summary_request(cfg: &AiConfig, title: &str, duration_ms: Option<i64>, segments: &[Segment]) -> Value {
    let length = duration_ms.map(|d| format!("{}:{:02}", d / 60_000, (d / 1000) % 60)).unwrap_or_else(|| "unknown".into());
    json!({
        "model": cfg.summary_model,
        "max_tokens": 8000,
        "system": SYSTEM_PROMPT,
        "output_config": {
            // Summarizing a transcript doesn't need deep reasoning; thinking is billed as output.
            "effort": "low",
            "format": { "type": "json_schema", "schema": overview_schema() }
        },
        "messages": [{
            "role": "user",
            "content": format!("Title: {title}\nLength: {length}\n\nTranscript:\n{}", transcript_for_prompt(segments)),
        }]
    })
}

#[derive(Deserialize)]
struct OverviewJson {
    summary: String,
    #[serde(default)]
    chapters: Vec<ChapterJson>,
    #[serde(default)]
    action_items: Vec<String>,
    #[serde(default)]
    suggested_title: String,
}

#[derive(Deserialize)]
struct ChapterJson {
    start_seconds: f64,
    title: String,
}

/// Reads a Messages API response. Checks `stop_reason` before trusting the content.
pub fn parse_summary_response(body: &Value, duration_ms: Option<i64>) -> anyhow::Result<Overview> {
    match body["stop_reason"].as_str() {
        Some("end_turn") | Some("stop_sequence") => {}
        Some("refusal") => {
            let category = body["stop_details"]["category"].as_str().unwrap_or("unspecified");
            return Err(Fatal(format!("The AI declined to summarize this video ({category}).")).into());
        }
        Some("max_tokens") => return Err(Fatal("The summary was cut off (max_tokens).".into()).into()),
        other => anyhow::bail!("unexpected stop_reason {other:?}"),
    }
    let text = body["content"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|b| b["type"] == "text"))
        .and_then(|b| b["text"].as_str())
        .ok_or_else(|| anyhow::anyhow!("response has no text block"))?;
    let parsed: OverviewJson = serde_json::from_str(text).map_err(|e| anyhow::anyhow!("summary isn't valid JSON: {e}"))?;
    let chapters = normalize_chapters(
        parsed.chapters.into_iter().map(|c| Chapter { start_ms: (c.start_seconds * 1000.0).round() as i64, title: c.title }).collect(),
        duration_ms,
    );
    let clean = |s: &str| s.trim().trim_matches('"').trim().to_string();
    Ok(Overview {
        summary: parsed.summary.trim().to_string(),
        chapters,
        action_items: parsed.action_items.iter().map(|a| clean(a)).filter(|a| !a.is_empty()).take(12).collect(),
        suggested_title: Some(clean(&parsed.suggested_title).trim_end_matches(['.', '!']).to_string()).filter(|t| !t.is_empty()),
        input_tokens: body["usage"]["input_tokens"].as_i64(),
        output_tokens: body["usage"]["output_tokens"].as_i64(),
    })
}

/// Sorted, de-duplicated, inside the video, first chapter at 0:00.
pub fn normalize_chapters(mut chapters: Vec<Chapter>, duration_ms: Option<i64>) -> Vec<Chapter> {
    chapters.retain(|c| !c.title.trim().is_empty() && c.start_ms >= 0 && duration_ms.is_none_or(|d| c.start_ms < d));
    chapters.sort_by_key(|c| c.start_ms);
    chapters.dedup_by(|b, a| b.start_ms - a.start_ms < 2_000);
    if let Some(first) = chapters.first_mut() {
        first.start_ms = 0;
    }
    for c in &mut chapters {
        c.title = c.title.trim().to_string();
    }
    chapters.truncate(12);
    chapters
}

pub async fn summarize(cfg: &AiConfig, title: &str, duration_ms: Option<i64>, segments: &[Segment]) -> anyhow::Result<Overview> {
    let Some(key) = &cfg.anthropic_api_key else { return Err(Fatal("summaries aren't configured".into()).into()) };
    let res = http()
        .post(format!("{}/v1/messages", cfg.anthropic_base_url))
        .header("x-api-key", key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&summary_request(cfg, title, duration_ms, segments))
        .send()
        .await?;
    let code = res.status();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    if code == reqwest::StatusCode::UNAUTHORIZED || code == reqwest::StatusCode::FORBIDDEN {
        return Err(Fatal(format!("Anthropic rejected the API key ({code}). Check ANTHROPIC_API_KEY.")).into());
    }
    if code == reqwest::StatusCode::BAD_REQUEST || code == reqwest::StatusCode::NOT_FOUND {
        return Err(Fatal(format!("Anthropic API error {code}: {}", body["error"]["message"].as_str().unwrap_or("unknown"))).into());
    }
    if !code.is_success() {
        anyhow::bail!("Anthropic API returned {code}: {}", body["error"]["message"].as_str().unwrap_or("unknown"));
    }
    parse_summary_response(&body, duration_ms)
}

// ---------------------------------------------------------------- storage

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AiRow {
    pub status: String,
    pub message: Option<String>,
    pub language: Option<String>,
    pub transcript_json: Option<String>,
    pub summary: Option<String>,
    pub chapters_json: Option<String>,
    pub action_items_json: Option<String>,
    pub suggested_title: Option<String>,
}

impl AiRow {
    pub fn transcript(&self) -> Vec<Segment> {
        self.transcript_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
    }
    pub fn chapters(&self) -> Vec<Chapter> {
        self.chapters_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
    }
    pub fn action_items(&self) -> Vec<String> {
        self.action_items_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
    }
}

pub async fn get(db: &SqlitePool, video_id: &str) -> sqlx::Result<Option<AiRow>> {
    sqlx::query_as::<_, AiRow>(
        "SELECT status, message, language, transcript_json, summary, chapters_json, action_items_json, suggested_title \
         FROM video_ai WHERE video_id = ?",
    )
    .bind(video_id)
    .fetch_optional(db)
    .await
}

/// Starts over: clears previous results and marks the overview pending.
pub async fn reset(db: &SqlitePool, video_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO video_ai (video_id, status, updated_at) VALUES (?1, 'pending', ?2) \
         ON CONFLICT(video_id) DO UPDATE SET status = 'pending', message = NULL, transcript_json = NULL, summary = NULL, \
         chapters_json = NULL, action_items_json = NULL, suggested_title = NULL, updated_at = ?2",
    )
    .bind(video_id)
    .bind(now_millis())
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn set_status(db: &SqlitePool, video_id: &str, status: &str, message: Option<&str>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO video_ai (video_id, status, message, updated_at) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(video_id) DO UPDATE SET status = ?2, message = ?3, updated_at = ?4",
    )
    .bind(video_id)
    .bind(status)
    .bind(message)
    .bind(now_millis())
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn save_transcript(db: &SqlitePool, video_id: &str, segments: &[Segment], language: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE video_ai SET transcript_json = ?, language = ?, updated_at = ? WHERE video_id = ?")
        .bind(serde_json::to_string(segments).unwrap_or_else(|_| "[]".into()))
        .bind(language)
        .bind(now_millis())
        .bind(video_id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn save_overview(db: &SqlitePool, video_id: &str, o: &Overview, model: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE video_ai SET status = 'ready', message = NULL, summary = ?, chapters_json = ?, action_items_json = ?, \
         suggested_title = ?, model = ?, input_tokens = ?, output_tokens = ?, updated_at = ? WHERE video_id = ?",
    )
    .bind(&o.summary)
    .bind(serde_json::to_string(&o.chapters).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&o.action_items).unwrap_or_else(|_| "[]".into()))
    .bind(&o.suggested_title)
    .bind(model)
    .bind(o.input_tokens)
    .bind(o.output_tokens)
    .bind(now_millis())
    .bind(video_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Videos the user may see whose transcript contains `query`, with the first matching line.
pub async fn search_transcripts(db: &SqlitePool, user_id: &str, query: &str, limit: i64) -> sqlx::Result<Vec<(String, Segment)>> {
    let q = query.trim().to_lowercase();
    if q.chars().count() < 2 {
        return Ok(vec![]);
    }
    let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.video_id, a.transcript_json FROM video_ai a JOIN videos v ON v.id = a.video_id \
         WHERE (v.owner_id = ?1 OR v.visibility != 'private') AND a.transcript_json LIKE ?2 ESCAPE '\\' \
         ORDER BY v.created_at DESC LIMIT ?3",
    )
    .bind(user_id)
    .bind(like)
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, json)| {
            let segs: Vec<Segment> = serde_json::from_str(&json).ok()?;
            let hit = segs.into_iter().find(|s| s.text.to_lowercase().contains(&q))?;
            Some((id, hit))
        })
        .collect())
}

/// ~90 characters of `text` around the first match of `query`, with ellipses.
pub fn snippet(text: &str, query: &str) -> String {
    let lower = text.to_lowercase();
    let Some(byte_pos) = lower.find(&query.trim().to_lowercase()) else { return text.chars().take(90).collect() };
    let pos = lower[..byte_pos].chars().count();
    let chars: Vec<char> = text.chars().collect();
    let mut start = pos.saturating_sub(35);
    if start <= 12 {
        start = 0;
    } else if let Some(space) = chars[start..pos].iter().position(|c| c.is_whitespace()) {
        start += space + 1; // don't start mid-word
    }
    let end = (pos + 55).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out = format!("…{}", out.trim_start());
    }
    if end < chars.len() {
        out = format!("{}…", out.trim_end());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets() {
        assert_eq!(snippet("Please test it on your phone before Friday.", "friday"), "Please test it on your phone before Friday.");
        let long = format!("{} needle {}", "a".repeat(100), "b".repeat(100));
        let s = snippet(&long, "NEEDLE");
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"), "{s}");
    }

    fn seg(start: f64, end: f64, text: &str) -> WhisperSegment {
        WhisperSegment { start, end, text: text.into() }
    }

    #[test]
    fn merges_chunks_with_offsets() {
        let a = WhisperResult { text: "a".into(), segments: vec![seg(0.0, 2.5, " Hello "), seg(2.5, 3.0, "  ")], transcription_info: Some(WhisperInfo { language: Some("nl".into()) }) };
        let b = WhisperResult { text: "b".into(), segments: vec![seg(1.0, 2.0, "Second part")], transcription_info: None };
        let (merged, lang) = merge_segments(&[(1, b), (0, a)]);
        assert_eq!(lang.as_deref(), Some("nl"));
        assert_eq!(merged, vec![
            Segment { start_ms: 0, end_ms: 2500, text: "Hello".into() },
            Segment { start_ms: 301_000, end_ms: 302_000, text: "Second part".into() },
        ]);
    }

    #[test]
    fn deepgram_request_and_parsing() {
        let mut cfg = AiConfig { deepgram_model: "nova-3".into(), deepgram_base_url: "https://api.deepgram.com".into(), ..Default::default() };
        assert_eq!(
            deepgram_url(&cfg),
            "https://api.deepgram.com/v1/listen?model=nova-3&smart_format=true&punctuate=true&utterances=true&detect_language=true"
        );
        cfg.deepgram_language = Some("multi".into());
        assert!(deepgram_url(&cfg).ends_with("&language=multi"));

        let body = json!({
            "metadata": { "duration": 7.0 },
            "results": {
                "channels": [{ "detected_language": "nl", "alternatives": [{ "transcript": "Hoi team. Test dit.", "words": [] }] }],
                "utterances": [
                    { "start": 2.5, "end": 4.0, "transcript": "Test dit.", "speaker": 0 },
                    { "start": 0.0, "end": 2.4, "transcript": " Hoi team. ", "speaker": 0 },
                    { "start": 5.0, "end": 5.5, "transcript": "  " }
                ]
            }
        });
        let (segs, lang) = parse_deepgram(&body);
        assert_eq!(lang.as_deref(), Some("nl"));
        assert_eq!(segs, vec![
            Segment { start_ms: 0, end_ms: 2400, text: "Hoi team.".into() },
            Segment { start_ms: 2500, end_ms: 4000, text: "Test dit.".into() },
        ]);

        // No utterances: paragraph sentences, then the plain transcript.
        let paras = json!({ "results": { "channels": [{ "alternatives": [{ "languages": ["en-US"], "paragraphs": { "paragraphs": [
            { "sentences": [{ "text": "First.", "start": 0.1, "end": 1.0 }, { "text": "Second.", "start": 1.2, "end": 2.0 }] }
        ] } }] }] } });
        let (segs, lang) = parse_deepgram(&paras);
        assert_eq!((segs.len(), lang.as_deref()), (2, Some("en")));
        let plain = json!({ "metadata": { "duration": 3.0 }, "results": { "channels": [{ "alternatives": [{ "transcript": "Just text" }] }] } });
        assert_eq!(parse_deepgram(&plain).0, vec![Segment { start_ms: 0, end_ms: 3000, text: "Just text".into() }]);
        assert!(parse_deepgram(&json!({})).0.is_empty());
    }

    #[test]
    fn joins_fragments_into_lines() {
        // Utterances Deepgram returned for its spacewalk sample (live check, Nov 2026).
        let seg = |s: f64, e: f64, t: &str| Segment { start_ms: (s * 1000.0) as i64, end_ms: (e * 1000.0) as i64, text: t.into() };
        let lines = join_fragments(vec![
            seg(0.0, 3.92, "Yeah. As as much as, it's worth celebrating,"),
            seg(4.4, 6.24, "the first, spacewalk,"),
            seg(6.4, 8.3, "with an all female team,"),
            seg(8.5, 12.5, "I think many of us are looking forward to it just being normal."),
            seg(12.9, 13.3, "And,"),
            seg(13.9, 21.9, "I think if it signifies anything, it is, to honor the the women who came before us, who, were skilled and qualified,"),
            seg(22.3, 25.9, "and didn't get the same opportunities that we have today."),
        ]);
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec![
            "Yeah. As as much as, it's worth celebrating, the first, spacewalk, with an all female team,",
            "I think many of us are looking forward to it just being normal.",
            "And, I think if it signifies anything, it is, to honor the the women who came before us, who, were skilled and qualified,",
            "and didn't get the same opportunities that we have today.",
        ]);
        assert_eq!((lines[0].start_ms, lines[0].end_ms), (0, 8300), "a joined line spans its pieces");
        assert!(lines.iter().all(|l| l.text.chars().count() <= MAX_LINE_CHARS));

        // A long pause keeps pieces apart even mid-sentence.
        let apart = join_fragments(vec![seg(0.0, 1.0, "So,"), seg(5.0, 6.0, "next topic.")]);
        assert_eq!(apart.len(), 2);
    }

    #[test]
    fn builds_vtt() {
        let v = to_vtt(&[Segment { start_ms: 0, end_ms: 2500, text: "Hi".into() }, Segment { start_ms: 3_725_042, end_ms: 3_725_042, text: "a --> b".into() }]);
        assert!(v.starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:02.500\nHi\n\n"), "{v}");
        assert!(v.contains("01:02:05.042 --> 01:02:08.042\na → b"), "{v}");
    }

    #[test]
    fn schema_is_strict_everywhere() {
        fn check(v: &Value) {
            if v["type"] == "object" {
                assert_eq!(v["additionalProperties"], false, "{v}");
            }
            if let Some(o) = v.as_object() {
                o.values().for_each(check);
            }
        }
        check(&overview_schema());
    }

    #[test]
    fn request_shape() {
        let cfg = AiConfig { summary_model: "claude-haiku-5-5".into(), ..Default::default() };
        let r = summary_request(&cfg, "Demo", Some(65_000), &[Segment { start_ms: 61_000, end_ms: 62_000, text: "Bye".into() }]);
        assert_eq!(r["model"], "claude-haiku-5-5");
        assert_eq!(r["output_config"]["effort"], "low");
        assert_eq!(r["output_config"]["format"]["type"], "json_schema");
        assert!(r["messages"][0]["content"].as_str().unwrap().contains("Length: 1:05\n\nTranscript:\n[1:01] Bye"));
        assert!(r.get("thinking").is_none() && r.get("temperature").is_none());
    }

    fn response(stop: &str, text: &str) -> Value {
        json!({
            "type": "message", "role": "assistant", "stop_reason": stop,
            "content": [{ "type": "thinking", "thinking": "", "signature": "x" }, { "type": "text", "text": text }],
            "usage": { "input_tokens": 1200, "output_tokens": 300 }
        })
    }

    #[test]
    fn parses_summary() {
        let text = json!({
            "summary": " Walkthrough of the Q4 roadmap. ",
            "chapters": [ { "start_seconds": 75.4, "title": "Billing" }, { "start_seconds": 4.0, "title": "Intro" },
                          { "start_seconds": 77.0, "title": "dupe" }, { "start_seconds": 999.0, "title": "past the end" } ],
            "action_items": ["Review the doc by Friday", " "],
            "suggested_title": "\"Q4 roadmap walkthrough.\""
        })
        .to_string();
        let o = parse_summary_response(&response("end_turn", &text), Some(120_000)).unwrap();
        assert_eq!(o.summary, "Walkthrough of the Q4 roadmap.");
        assert_eq!(o.chapters, vec![Chapter { start_ms: 0, title: "Intro".into() }, Chapter { start_ms: 75_400, title: "Billing".into() }]);
        assert_eq!(o.action_items, vec!["Review the doc by Friday".to_string()]);
        assert_eq!(o.suggested_title.as_deref(), Some("Q4 roadmap walkthrough"));
        assert_eq!((o.input_tokens, o.output_tokens), (Some(1200), Some(300)));
    }

    #[test]
    fn refusals_and_truncation_are_fatal() {
        let mut r = response("refusal", "");
        r["stop_details"] = json!({ "type": "refusal", "category": "cyber" });
        let e = parse_summary_response(&r, None).unwrap_err();
        assert!(e.downcast_ref::<Fatal>().is_some() && e.to_string().contains("cyber"));
        let e = parse_summary_response(&response("max_tokens", "{"), None).unwrap_err();
        assert!(e.downcast_ref::<Fatal>().is_some());
        assert!(parse_summary_response(&response("end_turn", "not json"), None).is_err());
    }
}
