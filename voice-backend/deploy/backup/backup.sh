#!/usr/bin/env bash
# Backs up the voice database every night (BACKUP_AT, default 02:30 in
# BACKUP_TZ, default Asia/Kolkata) to /backups, keeping BACKUP_KEEP_DAYS
# (default 14) days. With BACKUP_S3_BUCKET set, each file is also copied to
# that bucket (endpoint and keys default to the S3_* settings) and old
# copies there are removed after the same number of days.
#
#   backup.sh          run forever, once a night
#   backup.sh --once   one backup now, then exit (also: restore check)
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL is required}"
AT=${BACKUP_AT:-02:30}
KEEP=${BACKUP_KEEP_DAYS:-14}
export TZ=${BACKUP_TZ:-Asia/Kolkata}
DIR=/backups

log() { printf '%s backup: %s\n' "$(date -Iseconds)" "$*"; }

s3_ready() {
  [[ -n ${BACKUP_S3_BUCKET:-} ]] || return 1
  mcli alias set dst "${BACKUP_S3_ENDPOINT:-${S3_ENDPOINT:-https://s3.amazonaws.com}}" \
    "${BACKUP_S3_ACCESS_KEY:-${S3_ACCESS_KEY:-}}" "${BACKUP_S3_SECRET_KEY:-${S3_SECRET_KEY:-}}" >/dev/null
}

one() {
  local file
  file="$DIR/voice-$(date +%Y%m%d-%H%M%S).dump"
  log "dumping to $file"
  pg_dump --format=custom --no-owner --dbname="$DATABASE_URL" --file="$file.part"
  mv "$file.part" "$file"
  # A dump that cannot be listed is not a backup.
  pg_restore --list "$file" >/dev/null
  log "ok, $(du -h "$file" | cut -f1)"
  find "$DIR" -name 'voice-*.dump' -mtime "+$KEEP" -delete
  if s3_ready; then
    mcli cp --quiet "$file" "dst/$BACKUP_S3_BUCKET/backups/$(basename "$file")" >/dev/null
    mcli rm --quiet --recursive --force --older-than "${KEEP}d" "dst/$BACKUP_S3_BUCKET/backups/" || true
    log "copied to s3://$BACKUP_S3_BUCKET/backups/"
  fi
}

mkdir -p "$DIR"
if [[ ${1:-} == --once ]]; then
  one
  exit 0
fi
log "nightly at $AT $TZ, keeping $KEEP days${BACKUP_S3_BUCKET:+, copying to s3://$BACKUP_S3_BUCKET}"
while true; do
  now=$(date +%s)
  next=$(date -d "today $AT" +%s)
  ((next > now)) || next=$(date -d "tomorrow $AT" +%s)
  sleep $((next - now))
  one || log "FAILED (will try again tomorrow)"
done
