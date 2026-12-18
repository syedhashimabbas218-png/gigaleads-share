-- Editing before sharing, and "Clean sound". The uncut recording (base_file) is kept; the file
-- people watch (videos.playback_file) is made from it by the render job.
CREATE TABLE video_media (
    video_id          TEXT PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
    -- The uncut recording: play.webm until the background re-encode finishes, then an MP4.
    base_file         TEXT NOT NULL,
    base_duration_ms  INTEGER,
    -- Which sound base_file carries: original | clean.
    base_audio        TEXT NOT NULL DEFAULT 'original',
    -- The owner's "Clean sound" switch.
    clean_sound       INTEGER NOT NULL DEFAULT 1,
    -- pending | ready | none (no sound, or this server can't clean) | failed
    clean_state       TEXT NOT NULL DEFAULT 'pending',
    original_audio    TEXT,
    clean_audio       TEXT,
    -- Loudness per 100 ms of the uncut recording, 0-255, for the editor's waveform: JSON array.
    peaks_json        TEXT,
    -- Removed parts, in ms of the uncut recording: JSON [[start, end], ...].
    cuts_json         TEXT NOT NULL DEFAULT '[]',
    -- The removed parts the playback file, comment times and reaction times reflect.
    applied_cuts_json TEXT NOT NULL DEFAULT '[]',
    -- Bumped on every save; names the rendered file and its captions.
    rev               INTEGER NOT NULL DEFAULT 0,
    applied_rev       INTEGER NOT NULL DEFAULT 0,
    render_error      TEXT,
    -- Captions for the edited video (the uncut ones are captions.vtt).
    captions_file     TEXT,
    updated_at        INTEGER NOT NULL
);
