#!/usr/bin/env bash
# Sends real speech through the whole pipeline (upload -> FFmpeg -> transcription -> captions)
# and prints the transcript. Use it once to check your Deepgram key works.
#
#   1. Start the server with DEEPGRAM_API_KEY set (and ANTHROPIC_API_KEY for the summary).
#   2. tests/real-transcribe.sh [audio-file]
#
# Without an argument it uses Deepgram's public sample recording (about 25 seconds of English).
# Cost: a fraction of a cent.
set -euo pipefail

APP=${APP_ORIGIN:-http://app.localhost:3000}
HOST=$(echo "$APP" | sed -E 's#^https?://##; s#/.*$##')
PORT=${HOST##*:}
RESOLVE=()
case "$HOST" in *.localhost:*) RESOLVE=(--resolve "$HOST:127.0.0.1") ;; esac
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

AUDIO=${1:-}
if [ -z "$AUDIO" ]; then
  AUDIO="$WORK/sample.wav"
  curl -sSfL --max-time 60 -o "$AUDIO" https://dpgr.am/spacewalk.wav
fi

# A screen-recording-like WebM: a still frame plus the speech.
ffmpeg -y -hide_banner -loglevel error -f lavfi -i color=c=0x0a0a0a:s=1280x720:r=15 -i "$AUDIO" \
  -shortest -c:v libvpx-vp9 -b:v 200k -deadline realtime -cpu-used 8 -c:a libopus "$WORK/clip.webm"

api() { curl -sS "${RESOLVE[@]}" "$@"; }
ID=$(api -X POST -H 'content-type: application/json' \
  -d '{"title":"Transcription check","mime":"video/webm;codecs=vp9,opus"}' "$APP/api/app/videos" |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
api -o /dev/null -X PUT --data-binary @"$WORK/clip.webm" "$APP/api/app/videos/$ID/chunks/0"
api -o /dev/null -X POST -H 'content-type: application/json' \
  -d '{"chunk_count":1,"mime":"video/webm;codecs=vp9,opus"}' "$APP/api/app/videos/$ID/complete"
echo "Uploaded as $APP/v/$ID — waiting for the transcript…"

for _ in $(seq 1 90); do
  sleep 2
  OUT=$(api -X POST -d "id=$ID" "$APP/api/app/get_overview")
  STATUS=$(echo "$OUT" | python3 -c 'import json,sys; print(json.load(sys.stdin)["status"])')
  case "$STATUS" in
    pending | transcribing | summarizing) continue ;;
  esac
  echo "$OUT" | python3 -c '
import json, sys
o = json.load(sys.stdin)
print("status:", o["status"], "-", o.get("message") or "")
for l in o["transcript"]:
    t, text = l["start_ms"] // 1000, l["text"]
    print(f"  [{t // 60}:{t % 60:02d}] {text}")
if o.get("summary"):
    print("summary:", o["summary"])
sys.exit(0 if o["status"] == "ready" and o["transcript"] else 1)
'
  exit $?
done
echo "Timed out waiting for the transcript (status: $STATUS)"
exit 1
