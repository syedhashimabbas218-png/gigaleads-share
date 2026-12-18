# Gigaleads Share

An internal Loom-style screen recorder for a small team. Record your screen, camera and voice
in the browser; the link is ready the moment you stop. Share it with the team, or with anyone
outside through a public link you can switch off at any time.

"Gigaleads Share" is the working name. Internal code still uses `reel` (crate names, the `reel-server`
binary, file paths and service names), which nobody sees.

## How it fits together

```
 Team (web app + Chrome extension)          Outside viewers
                 │                                │
                 └──────── share.gigaleads.nl ────┘
                                  │ HTTPS (Caddy, automatic certificate)
 ┌──────────────────────── Contabo VPS ────────────────────────┐
 │  One Rust app: axum + Leptos                                │
 │   • /auth/*  Sign in with Google (Workspace accounts only)  │
 │   • /s/*     public share pages        • SQLite (metadata)  │
 │   • /m/*     video files, signed links • /srv/reel/data     │
 │   • the rest: team app + API           • FFmpeg job runner  │
 └──────────────┬──────────────────────────────┬───────────────┘
                │ Deepgram + Claude (AI)       │ every 4 hours
                ▼                              ▼
       transcripts, summaries        restic → Google Shared Drive
                                     (plus Contabo auto-backups)
```

One address, routed by path (`crates/server/src/site.rs`):

| Paths | Serves | Access |
|---|---|---|
| `/auth/…` | login page, Google sign-in, sign-out | anyone |
| `/s/<token>`, `/api/public/…`, `/pkg/…`, `/assets/…` | share pages, their thumbnail, the public API, static files | public |
| `/m/<id>/<file>` | video files, thumbnails, captions | HMAC-signed URLs that expire |
| everything else | library, recorder, video pages, API | signed-in team member |

**Sign-in** is "Sign in with Google" (OpenID Connect, `crates/core/src/google.rs`). The app checks the ID
token's signature against Google's keys, the audience, the issuer, the nonce, that the email is verified, and
that the account belongs to `ALLOWED_EMAIL_DOMAINS` (the Workspace `hd` claim, so personal Gmail accounts are
refused). The session is an HttpOnly cookie that lasts 30 days and renews while you use it; the database
stores only its hash. Changes (POST/PUT/DELETE) from other sites are refused.

For local development the same binary can also serve three hostnames (`app.`, `watch.`, `media.localhost`),
each limited to its own part.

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

### Recording quality
- **Automatic**: the screen is captured at its own resolution up to 1440p, 30 fps, with a bitrate that
  follows the size (3 to 8 Mbps) and the "detail" content hint so text stays sharp. The camera is
  captured at 720p. The MP4 viewers watch is encoded at CRF 22 (`TRANSCODE_CRF`) and keeps 1440p.
- **Clean sound**: after upload, the server removes background noise with DeepFilterNet 3 (open source,
  MIT/Apache-2.0, built into the server from source; `crates/core/src/denoise.rs`), then evens out the
  volume with FFmpeg's `loudnorm`. It runs on the CPU, several times faster than real time. The original
  sound is kept, and the editor has a switch to go back to it.
- **Camera touch-ups** (off by default, remembered per browser): "Blur my background" uses MediaPipe's
  selfie segmentation and "Fix my lighting" lifts a dark face. Both run on the camera bubble in the
  browser, so they're in the recording. MediaPipe (Apache-2.0) is served from our own server:
  `deploy/fetch-vendor.sh` downloads pinned, hash-checked files into `public/assets/vendor/`, and the
  release build runs it. Blur loads about 10 MB the first time someone turns it on.

### Editing before sharing
The owner can open **Edit** on a video (`/v/<id>/edit`) to trim the start and end, split at the playhead
and remove a part, remove long pauses found from the transcript, and switch clean sound on or off, with
undo and redo. Nothing is cut from the original: the edits are saved as a list of removed ranges
(`video_media` table, `migrations/0006_edits_clean_sound.sql`) and a background job makes the edited MP4
with FFmpeg. The link stays the same. Comments and reactions move with the edits, and the transcript,
captions, chapters and search follow the edited timeline. Old files are removed an hour later.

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
show comment counts, and comments with a time get a marker on the timeline under the player.

### Views, viewers and reactions
- **Views** count unique viewers. Someone counts once they've watched about 3 seconds, or all of a very
  short video. The owner's own plays don't count. The player reports progress every few seconds, and
  on pause, at the end and when the tab is hidden. The video header shows "12 views" to everyone in the
  team, and library cards show the count too.
- **Who watched**: the owner can click the count to see each team member who watched, how much of the
  video they saw and when. It also shows how many people watched through the public link without being
  signed in, and which teammates haven't watched yet. Team members who open the public link while signed
  in are counted under their own name. Outsiders don't see view counts.
- **Reactions**: 👍 👏 ❤️ 😂 🎉 😮 🔥 👀 under the player, pinned to the moment you click. Hover a button
  to see who reacted; "Undo" takes your last reaction back. Reactions show as markers on the timeline
  alongside timestamped comments, and clicking a marker jumps there. People with the public link can
  react too, limited per video to 120 reactions per 10 minutes, and 40 from one browser.

Each public-link browser keeps a random key in local storage (`reel:viewer`) so it counts once. Tables:
`views` and `reactions` (`migrations/0005_views_reactions.sql`).

### Transcript search and downloads
Library search also looks inside transcripts. A match shows the line, and clicking it opens the video at that
moment (`/v/<id>?t=42`, which the player turns into a `#t=42` media fragment). The Transcript tab can copy
the transcript or download it as `.txt` or `.srt` subtitles.

## Repository layout

| Path | What |
|---|---|
| `crates/core` | Server-only: config, SQLite models, storage, signed URLs, Google sign-in and sessions, FFmpeg jobs |
| `crates/app` | Leptos UI (server-rendered + hydrated), server functions, `js/recorder.js` |
| `crates/frontend` | WebAssembly entry point (hydration) |
| `crates/server` | axum binary: path/host routing, auth guard, login pages, upload API, media serving |
| `migrations/` | SQLite schema |
| `extension/` | Chrome extension (launcher), see `extension/README.md` |
| `deploy/` | VPS install script, systemd units, Caddyfile, backup script, release build, `fetch-vendor.sh` |
| `public/assets/fonts/` | Inter, Space Grotesk and JetBrains Mono (SIL Open Font License, texts alongside) |
| `.github/workflows/` | CI (tests), Deploy (build + install on the VPS), Live AI check |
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

# Google sign-in on one address, against the mock Google (settings in .env.example):
LOGIN=google APP_ORIGIN=http://share.localhost:3000 node tests/e2e/record.cjs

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
- Public sharing works, and outsiders can't reach the library.
- Comments, reactions (with undo) and their timeline markers work. Watching counts as a view, but not for
  the owner. The owner sees who watched, and the library card shows views and comments.
- With `LOGIN=google`: signed-out visitors land on the login page, non-company accounts are refused,
  the API needs a session, cross-site writes are blocked, and sign-out ends the session. A second
  teammate watches and reacts on the team page and on the public link, and is listed once, by name.
- Background blur and lighting run on the camera bubble and are remembered.
- The editor trims, splits and removes a part, with undo and redo. After saving, the edited video is
  made in the background, is shorter, and comments and reactions move with it. Clean sound runs and
  the editor shows the sound wave.
- Crash recovery finishes an interrupted upload.
- No JavaScript or hydration errors are logged.

## Configuration

All settings are environment variables. See `.env.example` (dev) and `deploy/reel.env.example`
(production, every option documented). The most important ones:

| Variable | Purpose |
|---|---|
| `APP_ORIGIN`, `WATCH_ORIGIN`, `MEDIA_ORIGIN` | all `https://share.gigaleads.nl` in production (one address) |
| `AUTH_MODE` | `google` in production, `dev` locally (`cloudflare-access` is still supported) |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` | the OAuth client for Sign in with Google |
| `ALLOWED_EMAIL_DOMAINS` | Workspace domains that may sign in (`gigaleads.nl`) |
| `DATA_DIR` | videos, database, generated keys |
| `ALERT_WEBHOOK_URL` | Google Chat webhook for "disk 80% full" alerts |
| `DEEPGRAM_API_KEY`, `DEEPGRAM_LANGUAGE` | Deepgram transcription (preferred when set) |
| `CF_ACCOUNT_ID`, `CF_API_TOKEN` | Workers AI transcription (alternative) |
| `TRANSCRIBE_PROVIDER` | `auto` (default), `deepgram` or `workers-ai` |
| `ANTHROPIC_API_KEY` | Claude summaries, chapters and action items (AI overview) |

## Deploying to the VPS

Production is one address, **https://share.gigaleads.nl**, on one Contabo VPS. GitHub Actions builds and
installs it (`.github/workflows/deploy.yml`); after the first setup, every push to `main` that passes CI
is deployed automatically.

### One-time setup
1. **VPS:** Ubuntu 24.04, EU region, at least 4 vCPU / 8 GB RAM, auto-backups on. Note its IP address.
2. **DNS:** an `A` record `share.gigaleads.nl` → the VPS IP (if the domain is on Cloudflare: "DNS only",
   grey cloud).
3. **Deploy key:** on your laptop, `ssh-keygen -t ed25519 -f gigaleads-deploy -N ""`. Add the contents of
   `gigaleads-deploy.pub` to the VPS: `ssh-copy-id -i gigaleads-deploy.pub root@<VPS IP>` (or paste it
   into `/root/.ssh/authorized_keys`).
4. **Google sign-in:** in the Google Cloud console, signed in with your Workspace account:
   - Create a project "Gigaleads Share".
   - APIs & Services → OAuth consent screen: user type **Internal**, app name "Gigaleads Share".
   - Credentials → Create credentials → OAuth client ID → **Web application**. Authorized redirect URI:
     `https://share.gigaleads.nl/auth/callback`. Copy the client ID and secret.
5. **GitHub secrets** (repo → Settings → Secrets and variables → Actions → New repository secret):

   | Secret | Value |
   |---|---|
   | `VPS_HOST` | the VPS IP address |
   | `VPS_SSH_KEY` | the whole contents of the private key file `gigaleads-deploy` |
   | `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` | from step 4 |
   | `DEEPGRAM_API_KEY`, `ANTHROPIC_API_KEY` | already added |
   | `ALERT_WEBHOOK_URL` | optional: Google Chat webhook for disk alerts |

   Optional repository *variables*: `DOMAIN` (default `share.gigaleads.nl`), `ALLOWED_EMAIL_DOMAINS`
   (default `gigaleads.nl`), `DEEPGRAM_LANGUAGE` (`nl`, `en` or `multi`; default: detect per video).
6. **Deploy:** Actions → **Deploy** → Run workflow. The first run takes about 15 minutes (it compiles
   everything; later runs reuse the cache). It installs FFmpeg, Caddy and a firewall (SSH, HTTP, HTTPS
   only), the app as a systemd service, and checks that it answers. Caddy gets the HTTPS certificate as
   soon as DNS points at the server.

The run log prints the server's SSH host key; save that line as the `VPS_KNOWN_HOSTS` secret to pin it.

**Preview before Google sign-in:** run Deploy by hand with **preview** ticked. It needs only `VPS_HOST`
and `VPS_SSH_KEY`. It uses the real address if its DNS already points at the server, otherwise
`https://<server IP with dashes>.sslip.io` (a free name that points at the IP, so HTTPS and recording
work without DNS). The team app asks for user `team` and the
password in `/etc/reel/preview-password` on the server; share links stay public. A normal Deploy run
switches the server to the real address. Automatic deploys wait until the real address points at the
server, so they never replace a preview.

### On the server
| What | Where |
|---|---|
| App binary and web files | `/opt/reel` |
| Videos, database, generated signing key | `/srv/reel/data` |
| Settings (written by each deploy) | `/etc/reel/reel.env` |
| Your own extra settings (never overwritten) | `/etc/reel/local.env` |
| Logs | `journalctl -u reel -f`, `journalctl -u caddy` |
| Health | `https://share.gigaleads.nl/healthz` (database status and disk usage, for an uptime monitor) |

**Backups:** Contabo's auto-backups are the first line. For the off-site copy on a Google Shared Drive, follow
the comments at the top of `deploy/backup.sh` (rclone remote + `restic init`). The timer is already installed
and starts backing up every 4 hours once `/etc/reel/restic.pass` exists.

**More storage:** upgrade the Contabo plan, grow the filesystem, restart. Everything lives under `/srv/reel/data`.

**Manual install** (without GitHub Actions): `deploy/build-release.sh`, copy `dist/` to the server, write
`/etc/reel/reel.env` (see `deploy/reel.env.example`), then `sudo REEL_DOMAIN=share.gigaleads.nl ./install.sh`.

## Status and next steps

Done:
- Recording: screen, mic and camera bubble, pause/resume, discard, and uploading while recording
  with crash recovery.
- Processing: instant playback after stop, then a thumbnail and a background MP4 re-encode.
- Library and video page: rename, the three visibility levels, copy links, reset the public link,
  delete.
- Public share pages with link previews.
- Security: Sign in with Google (Workspace accounts only), path isolation and signed media URLs.
- Chrome extension launcher with policy-based setup.
- Ops: one-click deploy from GitHub Actions, HTTPS, firewall, backups, disk alerts.

Also done:
- The AI overview: transcript, captions, summary, chapters, action items and a suggested title.
- Deepgram or Workers AI transcription.
- Comments, including optional guest comments on public links.
- View counts, who watched (for the owner), and emoji reactions with a timeline of reactions and comments.
- Transcript search and downloads.
- A redesign of every screen (top navigation, home with "not watched yet" and activity, custom player
  with chapters and markers, recorder, editor, sign-in).
- Editing before sharing, clean sound on every video, and camera touch-ups.

The AI features were tested against strict mock APIs, and the Live AI check workflow confirmed the real
Deepgram and Anthropic keys work.

Next:
- Removing filler words automatically (Whisper already returns word timings).
- Emails to the owner when an outside viewer watches or comments (Workspace SMTP relay).

Known limits:
- The recorder targets Chrome/Edge. Firefox and Safari can record, but the camera bubble only
  appears in the page.
- The bubble is captured only when you share the entire screen.
- There's no upload rate limiting. It's fine for a 10-person team behind Google sign-in, but worth
  adding before wider use.
