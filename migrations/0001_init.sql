-- Reel initial schema. SQLite.
CREATE TABLE users (
    id          TEXT PRIMARY KEY,
    email       TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);

CREATE TABLE videos (
    id              TEXT PRIMARY KEY,
    owner_id        TEXT NOT NULL REFERENCES users(id),
    title           TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('recording', 'processing', 'ready', 'failed')),
    visibility      TEXT NOT NULL DEFAULT 'team' CHECK (visibility IN ('private', 'team', 'public')),
    -- Public link token. Separate from the id so a link can be revoked by rotating it.
    share_token     TEXT NOT NULL UNIQUE,
    source_mime     TEXT,
    chunk_count     INTEGER NOT NULL DEFAULT 0,
    duration_ms     INTEGER,
    width           INTEGER,
    height          INTEGER,
    -- File names relative to the video's directory.
    playback_file   TEXT,
    playback_mime   TEXT,
    thumbnail_file  TEXT,
    size_bytes      INTEGER,
    error           TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    completed_at    INTEGER
);
CREATE INDEX videos_by_created ON videos (created_at DESC);
CREATE INDEX videos_by_owner ON videos (owner_id, created_at DESC);

CREATE TABLE jobs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    video_id    TEXT NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,
    lane        TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'done', 'failed')),
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    run_after   INTEGER NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX jobs_pick ON jobs (lane, status, run_after, id);
