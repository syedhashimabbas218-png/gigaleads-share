#!/usr/bin/env bash
# Builds an optimized release and packs it, with the server setup files, into dist/.
# The Deploy workflow (.github/workflows/deploy.yml) runs this and ships dist/ to the VPS.
set -euo pipefail
cd "$(dirname "$0")/.."
deploy/fetch-vendor.sh
cargo leptos build --release
rm -rf dist && mkdir -p dist
cp target/release/reel-server dist/
cp -r target/site dist/site
cp deploy/install.sh deploy/backup.sh deploy/Caddyfile deploy/Caddyfile.preview deploy/reel.service \
   deploy/reel-backup.service deploy/reel-backup.timer deploy/reel.env.example dist/
echo "Built dist/ ($(du -sh dist | cut -f1))."
