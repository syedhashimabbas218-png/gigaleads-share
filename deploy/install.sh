#!/usr/bin/env bash
# Installs or updates Gigaleads Share on an Ubuntu 24.04 VPS. Safe to run again and again: the
# Deploy workflow runs it on every deploy.
#
#   sudo REEL_DOMAIN=share.gigaleads.nl ./install.sh      (from the unpacked dist/ folder)
#
# With REEL_PREVIEW=true it sets up a password-protected preview instead (Caddyfile.preview), for
# use before DNS and Google sign-in exist.
#
# What it does: installs FFmpeg, Caddy (HTTPS), restic + rclone (backups) and a firewall that
# only lets in SSH, HTTP and HTTPS; creates the `reel` user; puts the app in /opt/reel and the
# data in /srv/reel/data; starts everything and checks the app answers.
# Settings live in /etc/reel/reel.env (the Deploy workflow writes it from GitHub secrets).
# Your own extra settings go in /etc/reel/local.env, which is never overwritten.
set -euo pipefail
cd "$(dirname "$0")"
DOMAIN="${REEL_DOMAIN:?Set REEL_DOMAIN, e.g. REEL_DOMAIN=share.gigaleads.nl}"
PREVIEW="${REEL_PREVIEW:-false}"
[ "$(id -u)" = 0 ] || { echo "Run as root (sudo)." >&2; exit 1; }
export DEBIAN_FRONTEND=noninteractive

. /etc/os-release
if [ "${ID:-}" != ubuntu ] || [ "${VERSION_ID%%.*}" -lt 24 ]; then
  echo "WARNING: built and tested for Ubuntu 24.04; this is ${PRETTY_NAME:-unknown}." >&2
fi

# ---- Packages
missing=()
for p in ffmpeg curl ca-certificates gnupg ufw restic rclone sqlite3; do
  dpkg -s "$p" >/dev/null 2>&1 || missing+=("$p")
done
if [ ${#missing[@]} -gt 0 ]; then
  echo "==> Installing ${missing[*]}"
  apt-get update -q
  apt-get install -yq "${missing[@]}"
fi
if ! command -v caddy >/dev/null; then
  echo "==> Installing Caddy (official repository)"
  curl -1sLf https://dl.cloudsmith.io/public/caddy/stable/gpg.key \
    | gpg --dearmor --yes -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
  curl -1sLf https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt \
    > /etc/apt/sources.list.d/caddy-stable.list
  chmod o+r /usr/share/keyrings/caddy-stable-archive-keyring.gpg /etc/apt/sources.list.d/caddy-stable.list
  apt-get update -q
  apt-get install -yq caddy
fi

# ---- User and folders
id reel >/dev/null 2>&1 || useradd --system --home-dir /srv/reel --shell /usr/sbin/nologin reel
install -d -o reel -g reel -m 750 /srv/reel /srv/reel/data
install -d -m 755 /opt/reel
install -d -m 750 /etc/reel
chown root:reel /etc/reel && chmod 750 /etc/reel   # reel can read restic.pass (backups), not reel.env
if [ ! -f /etc/reel/reel.env ]; then
  install -m 600 reel.env.example /etc/reel/reel.env
  echo "Created /etc/reel/reel.env from the example. Fill it in (or run the Deploy workflow), then run this again." >&2
  exit 1
fi
chmod 600 /etc/reel/reel.env

# ---- The app: swap in the new binary and web files
echo "==> Installing the app"
install -m 755 reel-server /opt/reel/reel-server.new
mv -f /opt/reel/reel-server.new /opt/reel/reel-server
rm -rf /opt/reel/site.new /opt/reel/site.old
cp -r site /opt/reel/site.new
[ -d /opt/reel/site ] && mv /opt/reel/site /opt/reel/site.old
mv /opt/reel/site.new /opt/reel/site
rm -rf /opt/reel/site.old
install -m 755 backup.sh /opt/reel/backup.sh
install -m 644 reel.service reel-backup.service reel-backup.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --quiet reel reel-backup.timer
systemctl restart reel
systemctl start reel-backup.timer

# ---- HTTPS: Caddy gets and renews the certificate for $DOMAIN by itself
echo "==> Configuring Caddy for $DOMAIN"
if [ "$PREVIEW" = true ]; then
  [ -s /etc/reel/preview-password ] || (umask 077 && openssl rand -hex 12 > /etc/reel/preview-password)
  hash="$(caddy hash-password --plaintext "$(cat /etc/reel/preview-password)")"
  sed -e "s/{{DOMAIN}}/$DOMAIN/g" -e "s|{{PASSWORD_HASH}}|$hash|" Caddyfile.preview > /etc/caddy/Caddyfile.new
  echo "Preview: the team app asks for user \"team\" and the password in /etc/reel/preview-password."
else
  sed "s/{{DOMAIN}}/$DOMAIN/g" Caddyfile > /etc/caddy/Caddyfile.new
fi
caddy validate --adapter caddyfile --config /etc/caddy/Caddyfile.new >/dev/null
mv /etc/caddy/Caddyfile.new /etc/caddy/Caddyfile
systemctl enable --quiet caddy
systemctl reload-or-restart caddy
# If HTTPS doesn't come up, restart Caddy: a certificate request that failed earlier (say, while a
# firewall blocked ports 80/443) is otherwise only retried after a growing delay of hours.
https_up() { curl -fsS -m 5 -o /dev/null --resolve "$DOMAIN:443:127.0.0.1" "https://$DOMAIN/healthz" 2>/dev/null; }
up=false
for _ in $(seq 1 10); do if https_up; then up=true; break; fi; sleep 2; done
if [ "$up" = false ]; then
  echo "==> No certificate yet; restarting Caddy to request it now"
  systemctl restart caddy
  for _ in $(seq 1 20); do if https_up; then up=true; break; fi; sleep 3; done
fi
if [ "$up" = true ]; then echo "HTTPS is up for $DOMAIN"; else echo "WARNING: still no HTTPS certificate for $DOMAIN. Check: journalctl -u caddy -n 50" >&2; fi

# ---- Firewall: SSH (whatever port this session came in on), HTTP, HTTPS
ssh_port="${SSH_CONNECTION##* }"
ufw allow "${ssh_port:-22}/tcp" >/dev/null
ufw allow 22/tcp >/dev/null
ufw allow 80/tcp >/dev/null
ufw allow 443 >/dev/null
ufw status | grep -q "Status: active" || ufw --force enable >/dev/null

# ---- Is it up?
echo "==> Waiting for the app"
for _ in $(seq 1 30); do
  if curl -fsS --max-time 5 http://127.0.0.1:3000/healthz; then
    echo
    echo "Gigaleads Share is running. Public address: https://$DOMAIN"
    exit 0
  fi
  sleep 1
done
echo "The app didn't come up. Last log lines:" >&2
journalctl -u reel -n 60 --no-pager >&2
exit 1
