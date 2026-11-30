#!/usr/bin/env bash
# Encrypted, incremental backup of Gigaleads Share to a Google Shared Drive (restic + rclone).
# Runs every few hours via reel-backup.timer. Contabo's auto-backups are the first line of
# defence; this is the off-site copy.
#
# One-time setup (as the reel user):
#   rclone config            # remote "gdrive", type drive, scope "drive", a service account
#                            # added as Content manager on the Shared Drive, team_drive=<id>
#   export RESTIC_REPOSITORY=rclone:gdrive:reel-backups RESTIC_PASSWORD_FILE=/etc/reel/restic.pass
#   restic init
set -euo pipefail

: "${DATA_DIR:=/srv/reel/data}"
export RESTIC_REPOSITORY="${RESTIC_REPOSITORY:-rclone:gdrive:reel-backups}"
export RESTIC_PASSWORD_FILE="${RESTIC_PASSWORD_FILE:-/etc/reel/restic.pass}"

# The app writes a consistent DB copy to $DATA_DIR/backup/reel.sqlite every hour. Back up that
# copy, not the live database files.
restic backup "$DATA_DIR" \
  --tag reel \
  --exclude "$DATA_DIR/reel.sqlite" \
  --exclude "$DATA_DIR/reel.sqlite-wal" \
  --exclude "$DATA_DIR/reel.sqlite-shm" \
  --exclude "$DATA_DIR/tmp" \
  --exclude "$DATA_DIR/videos/*/chunks" \
  --exclude "$DATA_DIR/videos/*/.*.partial"

restic forget --tag reel --keep-hourly 24 --keep-daily 14 --keep-weekly 8 --keep-monthly 12 --prune
