# Gigaleads Share

An internal Loom-style screen recorder for a small team. Record your screen, camera and voice
in the browser; the link is ready the moment you stop. Share it with the team, or with anyone
outside through a public link you can switch off at any time.

"Gigaleads Share" is the working name. Internal code still uses `reel` (crate names, the `reel-server`
binary, file paths and service names), which nobody sees.

## How it fits together

```
 Team (web app + Chrome extension)      Outside viewers
         │ loom.example.com                     │ watch.example.com
         ▼                                      ▼
 Cloudflare Access + Google login       public: share pages only
         └─────────────────┬────────────────────┘
                           ▼
        Cloudflare Tunnel (pages, API, uploads)
                           ▼
 ┌─────────────────── Contabo VPS ───────────────────┐
 │  One Rust app: axum + Leptos                      │
 │   • pages + API          • SQLite (metadata)      │
 │   • job runner → FFmpeg  • /data: all videos      │
 │   • Caddy (TLS) for media.example.com             │
 └───────┬───────────────────────────┬───────────────┘
         │ signed, expiring links    │ every 4 hours
         ▼                           ▼
 Browsers play video          restic → Google Shared Drive
 straight from the VPS        (encrypted backups)
```

One binary serves three hostnames and enforces what each may do (`crates/server/src/site.rs`):

| Host | Serves | Access |
|---|---|---|
| `APP_ORIGIN` (loom.) | library, recorder, video pages, API | Cloudflare Access JWT, verified by the app |
| `WATCH_ORIGIN` (watch.) | `/s/<token>` share pages, their thumbnail and the public API | public |
| `MEDIA_ORIGIN` (media.) | `/m/<id>/<file>` video files | HMAC-signed URLs that expire |

### Recording flow
1. **Start**: the browser asks the server to create the video, so the link exists before the first frame.
2. **While recording**: MediaRecorder produces a WebM chunk every 2 s. Each chunk is `PUT` to the
   server right away and also kept in the browser's private storage (OPFS) until the server confirms it.
3. **Stop**: the last chunk goes up and `complete` is called. The server joins the chunks and remuxes
   them into a seekable file, which takes well under a second. The link is copied to the clipboard.
4. **Background**: a thumbnail and an H.264/AAC MP4 (plays everywhere, usually smaller) replace the
   quick remux. Intermediate files are removed an hour later.
5. **If the tab crashes or the network drops**: the next visit to `/record` uploads whatever is left
   in OPFS and finishes the video.

The camera bubble is a Document Picture-in-Picture window (Chrome/Edge). It floats over every app,
so when you share your **entire screen** it's in the recording, with no canvas compositing needed.

WebM is used because Chrome's MP4 recorder doesn't deliver chunks on schedule (it holds the video
until stop unless a keyframe interval is forced), which would break uploading while recording.

### AI overview
After a recording is finalized, the AI lane runs two background jobs:
1. **transcribe**: FFmpeg extracts the audio as mono 16 kHz MP3. It goes to **Deepgram Nova-3** in one
   request (language detected per video; set `DEEPGRAM_LANGUAGE` to `nl`, `en` or `multi` to fix it). Without
   a Deepgram key, it goes to **Workers AI Whisper** (`@cf/openai/whisper-large-v3-turbo`, voice-activity
   detection on) in 5-minute pieces that are merged into one timeline. The result is stored and written as
   `captions.vtt` (shown as captions in the player).
2. **summarize**: the timestamped transcript goes to Claude Haiku 5.5 over the Messages API (raw HTTP,
   `output_config.effort = "low"`, strict JSON schema). Claude writes a summary, chapters, action items and a
   suggested title, in the transcript's language.

The video page and the public page show this in the right-hand panel. **Overview** has the summary, clickable
chapters, action items and a "use suggested title" button. **Transcript** has click-to-seek lines that
highlight as the video plays. Owners can regenerate the overview. Without keys, the panel explains what to
configure. See `crates/core/src/ai.rs`.

### Transcription cost

| Provider | Price per hour of audio | Notes |
|---|---|---|
| Workers AI Whisper large-v3-turbo | ~$0.03 | Cheapest. The daily free allowance (10k neurons, about 3.5 hours of audio) likely covers a 10-person team at $0. Needs a Cloudflare account and token |
| Deepgram Nova-3, pay-as-you-go | ~$0.26 (single language), ~$0.31 (`multi`) | Already set up. Faster, one request per video, good punctuation |
| Workers AI Deepgram Nova-3 | ~$0.31 | Same model through Cloudflare. No price advantage |

Prices are list prices checked in November 2026. Check the vendors' pages before you rely on them.

### Comments
Team members comment on any video they can see. A comment can be pinned to the current moment ("at 0:42"),
and clicking that time jumps the player there. Authors can delete their own comments, and owners can delete
any comment on their video. In the Share dialog, owners can let people with the public link comment. Guests
enter a name, are marked "guest", and are limited to 30 comments per video per 10 minutes. Library cards
show comment counts.

### Transcript search and downloads
Library search also looks inside transcripts. A match shows the line, and clicking it opens the video at that
moment (`/v/<id>?t=42`, which the player turns into a `#t=42` media fragment). The Transcript tab can copy
the transcript or download it as `.txt` or `.srt` subtitles.

## Repository layout

| Path | What |
|---|---|
| `crates/core` | Server-only: config, SQLite models, storage, signed URLs, Access JWT verification, FFmpeg jobs |
| `crates/app` | Leptos UI (server-rendered + hydrated), server functions, `js/recorder.js` |
| `crates/frontend` | WebAssembly entry point (hydration) |
| `crates/server` | axum binary: host routing, auth guard, upload API, media serving |
| `migrations/` | SQLite schema |
| `extension/` | Chrome extension (launcher), see `extension/README.md` |
| `deploy/` | systemd units, Caddyfile, Cloudflare Tunnel config, backup script, release build |
| `tests/e2e/` | Playwright tests that record through the real UI |

## Local development

Requirements: Rust (stable), the `wasm32-unknown-unknown` target, `cargo-leptos`, FFmpeg with libx264.

```bash
rustup target add wasm32-unknown-unknown
cargo install cargo-leptos --locked
cp .env.example .env
cargo leptos watch
```

Open **http://app.localhost:3000** in Chrome. Addresses ending in `.localhost` always point at your own
machine, so the three hostnames work locally (`watch.localhost:3000`, `media.localhost:3000`).
In dev mode everyone is `DEV_USER_EMAIL`.

### Tests

```bash
cargo test -p reel-core -p reel-server        # auth, signing, storage, permissions, routing, AI request/response handling
cargo test -p reel-app --features ssr         # formatting
node tests/e2e/record.cjs                      # needs the server running and Playwright + Chromium
node tests/e2e/extension.cjs

# AI overview end-to-end, against a strict local mock of Workers AI + the Anthropic API:
node tests/e2e/mock-ai.cjs &                   # then start the server with the mock settings from .env.example
EXPECT_AI=1 node tests/e2e/record.cjs                              # Workers AI path
EXPECT_AI=1 EXPECT_TRANSCRIBER=deepgram node tests/e2e/record.cjs  # with DEEPGRAM_API_KEY set

# One-off check with your real Deepgram key: sends real speech through the pipeline, prints the transcript.
tests/real-transcribe.sh
```

`record.cjs` records through the UI with Chromium's fake screen, camera and mic, then checks the
following:
- The link exists right after stop and the video plays at the right length.
- The library shows the video with a thumbnail.
- Public sharing works, and the public host can't reach the library.
- Crash recovery finishes an interrupted upload.
- No JavaScript or hydration errors are logged.

## Configuration

All settings are environment variables. See `.env.example` (dev) and `deploy/reel.env.example`
(production, every option documented). The most important ones:

| Variable | Purpose |
|---|---|
| `APP_ORIGIN`, `WATCH_ORIGIN`, `MEDIA_ORIGIN` | the three hostnames |
| `AUTH_MODE` | `dev` or `cloudflare-access` |
| `CF_ACCESS_TEAM_DOMAIN`, `CF_ACCESS_AUD` | which Access application's tokens to accept |
| `ALLOWED_EMAIL_DOMAINS` | extra check on top of the Access policy |
| `DATA_DIR` | videos, database, generated keys |
| `ALERT_WEBHOOK_URL` | Google Chat webhook for "disk 80% full" alerts |
| `DEEPGRAM_API_KEY`, `DEEPGRAM_LANGUAGE` | Deepgram transcription (preferred when set) |
| `CF_ACCOUNT_ID`, `CF_API_TOKEN` | Workers AI transcription (alternative) |
| `TRANSCRIBE_PROVIDER` | `auto` (default), `deepgram` or `workers-ai` |
| `ANTHROPIC_API_KEY` | Claude summaries, chapters and action items (AI overview) |

## Deploying to the VPS

1. **Build:** `deploy/build-release.sh`, then copy `dist/` and `deploy/*` to the server.
2. **Install:** `sudo ./install.sh` installs FFmpeg, restic, rclone and Caddy, creates the `reel`
   user, and enables the service and the backup timer. Edit `/etc/reel/reel.env`.
3. **Cloudflare Tunnel** (`deploy/cloudflared.yml`): connect `loom.` and `watch.` to `127.0.0.1:3000`.
4. **Cloudflare Access:** add a self-hosted application for `loom.` only, with Google Workspace as
   the identity provider and a policy for your domain. Copy the team domain and AUD tag into
   `reel.env`.
5. **Media host:** DNS `media.` → VPS IP (DNS only, not proxied), with `deploy/Caddyfile` in
   `/etc/caddy/Caddyfile`. Firewall: allow 80 and 443 only, plus SSH from where you need it.
6. **Backups:** configure the rclone `gdrive` remote (a service account on a Shared Drive), then
   `restic init`. See the comments in `deploy/backup.sh`. Contabo auto-backups stay on as the
   first line of defence.
7. **Health:** `GET /healthz` reports database status and disk usage, for an uptime monitor.

To add storage later, upgrade the Contabo plan, grow the filesystem, and restart. Everything lives
under `DATA_DIR`, with paths relative to it.

## Status and next steps

Done:
- Recording: screen, mic and camera bubble, pause/resume, discard, and uploading while recording
  with crash recovery.
- Processing: instant playback after stop, then a thumbnail and a background MP4 re-encode.
- Library and video page: rename, the three visibility levels, copy links, reset the public link,
  delete.
- Public share pages with link previews.
- Security: host isolation, Access JWT verification and signed media URLs.
- Chrome extension launcher with policy-based setup.
- Ops: deploy files, backups, disk alerts.

Also done:
- The AI overview: transcript, captions, summary, chapters, action items and a suggested title.
- Deepgram or Workers AI transcription.
- Comments, including optional guest comments on public links.
- Transcript search and downloads.

The AI features were tested against strict mock APIs. They haven't been run against the real Deepgram,
Cloudflare or Anthropic APIs yet.

Next:
- Removing filler words automatically (Whisper already returns word timings).
- View counts.
- Trimming.
- Emails to the owner when an outside viewer watches or comments (Workspace SMTP relay).

Known limits:
- The recorder targets Chrome/Edge. Firefox and Safari can record, but the camera bubble only
  appears in the page.
- The bubble is captured only when you share the entire screen.
- There's no upload rate limiting. It's fine for a 10-person team behind Access, but worth adding
  before wider use.
