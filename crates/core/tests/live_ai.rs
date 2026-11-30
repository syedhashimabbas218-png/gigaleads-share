//! Live checks against the real AI APIs, using keys from the environment. Ignored by default so
//! normal test runs never spend money or need keys.
//!
//!   DEEPGRAM_API_KEY=... cargo test -p reel-core --test live_ai -- --ignored --nocapture
//!   (add ANTHROPIC_API_KEY=... to also check the Claude summary)
//!
//! Uses Deepgram's public sample recording (~25 s of English speech). Cost: a fraction of a cent.

use std::process::Command;

use reel_core::{ai, config::AiConfig};

const SAMPLE_URL: &str = "https://dpgr.am/spacewalk.wav";

fn cfg() -> AiConfig {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    AiConfig {
        transcribe_provider: "deepgram".into(),
        deepgram_api_key: var("DEEPGRAM_API_KEY"),
        deepgram_base_url: "https://api.deepgram.com".into(),
        deepgram_model: var("DEEPGRAM_MODEL").unwrap_or_else(|| "nova-3".into()),
        deepgram_language: var("DEEPGRAM_LANGUAGE"),
        anthropic_api_key: var("ANTHROPIC_API_KEY"),
        anthropic_base_url: "https://api.anthropic.com".into(),
        summary_model: var("AI_SUMMARY_MODEL").unwrap_or_else(|| "claude-haiku-5-5".into()),
        ..Default::default()
    }
}

/// The sample, converted exactly like the app converts recordings (mono 16 kHz MP3, 32 kbps).
async fn sample_mp3() -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("reel-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("sample.wav");
    let mp3 = dir.join("sample.mp3");
    let bytes = reqwest::get(SAMPLE_URL).await.and_then(|r| r.error_for_status()).expect("download sample").bytes().await.unwrap();
    std::fs::write(&wav, &bytes).unwrap();
    let status = Command::new("ffmpeg")
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "libmp3lame", "-b:a", "32k", "-f", "mp3"])
        .arg(&mp3)
        .status()
        .expect("ffmpeg is required");
    assert!(status.success(), "ffmpeg failed");
    let out = std::fs::read(&mp3).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

async fn transcript() -> (Vec<ai::Segment>, Option<String>) {
    let cfg = cfg();
    assert!(cfg.deepgram_api_key.is_some(), "DEEPGRAM_API_KEY is not set");
    let (segments, language) = ai::transcribe_deepgram(&cfg, sample_mp3().await).await.expect("Deepgram request failed");
    println!("language: {language:?}");
    for s in &segments {
        println!("  [{:>5.1}s] {}", s.start_ms as f64 / 1000.0, s.text);
    }
    (segments, language)
}

#[tokio::test]
#[ignore = "calls the real Deepgram API; needs DEEPGRAM_API_KEY"]
async fn live_deepgram_transcribes_speech() {
    let (segments, language) = transcript().await;
    assert!(segments.len() >= 2, "expected several lines, got {}", segments.len());
    assert!(segments.windows(2).all(|w| w[0].start_ms <= w[1].start_ms), "lines are out of order");
    assert_eq!(language.as_deref(), Some("en"));
    let text = segments.iter().map(|s| s.text.to_lowercase()).collect::<Vec<_>>().join(" ");
    assert!(text.contains("spacewalk"), "the sample talks about a spacewalk; got: {text}");
    println!("{}", ai::to_vtt(&segments).lines().take(6).collect::<Vec<_>>().join("\n"));
}

#[tokio::test]
#[ignore = "calls the real Deepgram and Anthropic APIs; needs both keys"]
async fn live_claude_summarizes_transcript() {
    let cfg = cfg();
    if cfg.anthropic_api_key.is_none() {
        println!("ANTHROPIC_API_KEY not set: skipping the summary check");
        return;
    }
    let (segments, _) = transcript().await;
    let o = ai::summarize(&cfg, "Spacewalk interview", Some(26_000), &segments).await.expect("Claude request failed");
    println!("summary: {}\nchapters: {:?}\naction items: {:?}\nsuggested title: {:?}", o.summary, o.chapters, o.action_items, o.suggested_title);
    println!("tokens: {:?} in / {:?} out", o.input_tokens, o.output_tokens);
    assert!(!o.summary.is_empty());
}
