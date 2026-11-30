#!/usr/bin/env bash
# First-time setup on a fresh Ubuntu/Debian VPS. Run as root from the unpacked dist/ folder
# together with the files in deploy/.
set -euo pipefail
apt-get update
apt-get install -y ffmpeg restic rclone caddy
id reel >/dev/null 2>&1 || useradd --system --home /srv/reel --shell /usr/sbin/nologin reel
mkdir -p /opt/reel /srv/reel/data /etc/reel
chown -R reel:reel /srv/reel
[ -f /etc/reel/reel.env ] || { cp reel.env.example /etc/reel/reel.env; chmod 600 /etc/reel/reel.env; echo "Edit /etc/reel/reel.env"; }
cp reel.service reel-backup.service reel-backup.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now reel reel-backup.timer
echo "Next: Caddyfile → /etc/caddy/Caddyfile, cloudflared tunnel (deploy/cloudflared.yml), rclone + restic init."
