-- Who watched what. One row per viewer per video: a team member (user_id set, viewer_key
-- "u:<user id>") or, on the public link, a browser (viewer_key "a:<random key>" it keeps in local
-- storage). Watching again updates the row, so the count is unique viewers.
CREATE TABLE views (
    video_id     TEXT NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
    viewer_key   TEXT NOT NULL,
    user_id      TEXT REFERENCES users(id) ON DELETE CASCADE,
    -- The most of the video seen in one sitting, and whether they reached the end.
    watched_ms   INTEGER NOT NULL DEFAULT 0,
    completed    INTEGER NOT NULL DEFAULT 0,
    first_at     INTEGER NOT NULL,
    last_at      INTEGER NOT NULL,
    PRIMARY KEY (video_id, viewer_key)
);
CREATE INDEX views_by_video ON views (video_id, last_at DESC);

-- Emoji reactions at a moment in the video, from team members (user_id) or people with the
-- public link (viewer_key, plus the name they gave when commenting, if any).
CREATE TABLE reactions (
    id            TEXT PRIMARY KEY,
    video_id      TEXT NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
    user_id       TEXT REFERENCES users(id) ON DELETE CASCADE,
    viewer_key    TEXT,
    guest_name    TEXT,
    emoji         TEXT NOT NULL,
    timestamp_ms  INTEGER,
    created_at    INTEGER NOT NULL,
    CHECK ((user_id IS NULL) <> (viewer_key IS NULL))
);
CREATE INDEX reactions_by_video ON reactions (video_id, created_at);
