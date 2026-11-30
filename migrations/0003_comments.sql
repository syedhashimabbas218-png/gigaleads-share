-- Timestamped comments from team members (user_id) or, when the owner allows it, guests on the
-- public link (guest_name).
CREATE TABLE comments (
    id            TEXT PRIMARY KEY,
    video_id      TEXT NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
    user_id       TEXT REFERENCES users(id),
    guest_name    TEXT,
    body          TEXT NOT NULL,
    -- Position in the video the comment refers to, if any.
    timestamp_ms  INTEGER,
    created_at    INTEGER NOT NULL,
    CHECK ((user_id IS NULL) <> (guest_name IS NULL))
);
CREATE INDEX comments_by_video ON comments (video_id, created_at);

-- Owner's choice: may people with the public link comment?
ALTER TABLE videos ADD COLUMN public_comments INTEGER NOT NULL DEFAULT 0;
