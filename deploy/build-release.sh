#!/usr/bin/env bash
# Builds an optimized release into dist/ (copy it to the VPS: /opt/reel).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo leptos build --release
rm -rf dist && mkdir -p dist
cp target/release/reel-server dist/
cp -r target/site dist/site
cp deploy/backup.sh dist/
echo "Built dist/ ($(du -sh dist | cut -f1)). Copy to the server, e.g.:"
echo "  rsync -a dist/ vps:/opt/reel/ && ssh vps sudo systemctl restart reel"
