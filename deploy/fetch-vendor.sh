#!/usr/bin/env bash
# Downloads the background-blur library (MediaPipe Tasks Vision and its selfie segmentation
# model, both Apache-2.0) into public/assets/vendor/mediapipe, so it's served from our own
# server. Versions are pinned and checked against known SHA-256 hashes. Safe to run again.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=public/assets/vendor/mediapipe
TV_VERSION=0.10.21
TV_URL="https://registry.npmjs.org/@mediapipe/tasks-vision/-/tasks-vision-${TV_VERSION}.tgz"
TV_SHA256=343736570f433c0100ffc360dbe70f09cc502a5fc573f5cd95954692edc9cfde
MODEL_URL=https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter/float16/1/selfie_segmenter.tflite
MODEL_SHA256=191ac9529ae506ee0beefa6b2c945a172dab9d07d1e802a290a4e4038226658b

if [ -f "$OUT/.version" ] && [ "$(cat "$OUT/.version")" = "$TV_VERSION-$MODEL_SHA256" ]; then
  echo "MediaPipe $TV_VERSION already in $OUT."
  exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 3 -o "$tmp/tv.tgz" "$TV_URL"
echo "$TV_SHA256  $tmp/tv.tgz" | sha256sum -c --quiet
curl -fsSL --retry 3 -o "$tmp/selfie_segmenter.tflite" "$MODEL_URL"
echo "$MODEL_SHA256  $tmp/selfie_segmenter.tflite" | sha256sum -c --quiet
mkdir -p "$tmp/x"
tar -xzf "$tmp/tv.tgz" -C "$tmp/x" package/vision_bundle.mjs package/wasm/vision_wasm_internal.js package/wasm/vision_wasm_internal.wasm

rm -rf "$OUT" && mkdir -p "$OUT/wasm"
cp "$tmp/x/package/vision_bundle.mjs" "$OUT/"
cp "$tmp/x/package/wasm/vision_wasm_internal.js" "$tmp/x/package/wasm/vision_wasm_internal.wasm" "$OUT/wasm/"
cp "$tmp/selfie_segmenter.tflite" "$OUT/"
echo "$TV_VERSION-$MODEL_SHA256" > "$OUT/.version"
echo "MediaPipe $TV_VERSION saved to $OUT ($(du -sh "$OUT" | cut -f1))."
