-- AI overview: transcript (Workers AI Whisper) and summary/chapters (Claude).
CREATE TABLE video_ai (
    video_id         TEXT PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
    -- pending | transcribing | summarizing | ready | failed | unavailable
    status           TEXT NOT NULL,
    -- Human-readable reason for failed/unavailable, or a note on a partial result.
    message          TEXT,
    language         TEXT,
    -- [{"s": start_ms, "e": end_ms, "t": "text"}, ...]
    transcript_json  TEXT,
    summary          TEXT,
    -- [{"start_ms": 0, "title": "..."}, ...]
    chapters_json    TEXT,
    -- ["...", ...]
    action_items_json TEXT,
    suggested_title  TEXT,
    model            TEXT,
    input_tokens     INTEGER,
    output_tokens    INTEGER,
    updated_at       INTEGER NOT NULL
);
