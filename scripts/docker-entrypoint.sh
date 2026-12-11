#!/bin/sh
# Starts the bundled `redis-server` and `lanrurugi-server` together in one container — matching
# legacy LANraragi's own real single-container deployment (Redis + app in one container; legacy
# supervises this via s6-overlay, this repo has no existing s6-overlay usage anywhere else so a
# plain POSIX trap-based wrapper is used instead).
#
# This script stays PID 1 for the container's whole lifetime (deliberately never `exec`s into
# either child) so its own `trap` keeps working — an `exec lanrurugi-server` here would replace
# this shell process entirely, silently dropping the trap below and leaving redis-server killed
# ungracefully (no AOF/RDB flush) on `docker stop` instead of shutting down cleanly first.
set -e

# One directory for everything this instance persists (thumbnails, the bundled Redis, downloaded
# models, rotating logs), so a deployment only has to mount the library plus one volume:
#
#   -v /srv/manga:/home/koyomi/lanrurugi/content
#   -v /srv/lanrurugi-data:/data
#   -e LANRURUGI_DATA_DIR=/data
#
# Unset keeps the per-path defaults the image has always used, which is what every existing
# deployment's compose expects — changing those silently would write thumbnails and the database
# into the container's writable layer, i.e. lose them on the next recreate. `--dir` on the Redis
# command line (below) overrides the `dir` baked into redis.conf, which is the only one of these
# paths that is not an environment variable on the server side.
DATA_DIR="${LANRURUGI_DATA_DIR:-}"
if [ -n "$DATA_DIR" ]; then
  # `DATA_DIR` is the single switch: it overrides the per-path variables (including the image's
  # own baked-in defaults) rather than only filling unset ones. Honouring a stale THUMB_DIR while
  # the database followed DATA_DIR moved half an instance and lost the other half, which is a much
  # worse failure than an operator not being able to override one path while using DATA_DIR.
  LANRURUGI_THUMB_DIR="$DATA_DIR/thumb"
  LANRURUGI_CACHE_DIR="$DATA_DIR/cache"
  LANRURUGI_LOG_DIRECTORY="$DATA_DIR/log"
  LANRURUGI_TEMP_DIR="$DATA_DIR/temp"
  LANRURUGI_ACTIVITY_DIR="$DATA_DIR/activity"
  # The server derives the recommendation model directory from the thumbnail directory's parent,
  # so `$DATA_DIR/models` follows from the line above without its own variable.
  export LANRURUGI_THUMB_DIR LANRURUGI_CACHE_DIR LANRURUGI_LOG_DIRECTORY LANRURUGI_TEMP_DIR \
    LANRURUGI_ACTIVITY_DIR
fi
# Without DATA_DIR the activity archive defaults to `<thumb>/activity`; with it, `$DATA_DIR/activity`.
# A deployment that moved its thumbnail directory into the volume brought the archive along at the
# old spot: move it once, inside the same volume, so earlier activity stays visible.
if [ -n "$DATA_DIR" ] && [ ! -e "$DATA_DIR/activity" ] && [ -d "$DATA_DIR/thumb/activity" ]; then
  mv "$DATA_DIR/thumb/activity" "$DATA_DIR/activity" \
    && echo "Moved the activity archive from $DATA_DIR/thumb/activity to $DATA_DIR/activity"
fi
REDIS_DIR="${LANRURUGI_DATABASE_DIR:-${DATA_DIR:+$DATA_DIR/database}}"
REDIS_DIR="${REDIS_DIR:-/home/koyomi/lanrurugi/database}"

# Switching an existing deployment to LANRURUGI_DATA_DIR without moving its data in would start on
# an empty database (it looks like every tag, category and reading position is gone, while the old
# database sits unused at the old path). When the old database path still holds one and the new one
# holds none, stop and say how to move it rather than start empty.
has_redis_data() { [ -e "$1/database.rdb" ] || [ -d "$1/appendonlydir" ]; }
OLD_REDIS_DIR=/home/koyomi/lanrurugi/database
if [ -n "$DATA_DIR" ] && [ "$REDIS_DIR" != "$OLD_REDIS_DIR" ] \
  && ! has_redis_data "$REDIS_DIR" && has_redis_data "$OLD_REDIS_DIR"; then
  echo "LANRURUGI_DATA_DIR=$DATA_DIR is set, but $REDIS_DIR has no database while $OLD_REDIS_DIR" >&2
  echo "still has one: the data was not moved. Stop the container, move the old directories into" >&2
  echo "the new volume (thumb, database, cache, models, log → <volume>/thumb, /database, …), remove" >&2
  echo "the old mounts, and start again. See the upgrade section of the install guide." >&2
  exit 1
fi
mkdir -p "$REDIS_DIR" "${LANRURUGI_THUMB_DIR:-/home/koyomi/lanrurugi/thumb}" \
  "${LANRURUGI_CACHE_DIR:-/home/koyomi/lanrurugi/cache}" \
  "${LANRURUGI_LOG_DIRECTORY:-/log}" "${LANRURUGI_TEMP_DIR:-/temp}" \
  "${LANRURUGI_ACTIVITY_DIR:-${LANRURUGI_THUMB_DIR:-/home/koyomi/lanrurugi/thumb}/activity}"

redis-server /etc/lanrurugi/redis.conf --dir "$REDIS_DIR" &
REDIS_PID=$!

redis_ready=false
for i in $(seq 1 50); do
  if [ "$(redis-cli -p 16379 PING 2>/dev/null)" = "PONG" ]; then
    redis_ready=true
    break
  fi
  sleep 0.1
done
if [ "$redis_ready" != "true" ]; then
  echo "Redis did not become ready in time" >&2
  exit 1
fi
# Give Redis a moment to finish any post-load readiness work before the app connects. Without
# this short pause the app's deadpool PING can race Redis's AOF/RDB load and exit with
# "Redis PING did not return PONG" (observed on a dev-container recreate).
sleep 0.2

# Best-effort MaxMind GeoLite2-City download/refresh — additive to the activity-log device-info
# feature (`lanrurugi_api::geoip`'s own docs), never required for the rest of the server to start.
# `geoipupdate` itself only reads its account/license key from /etc/GeoIP.conf, not environment
# variables directly, so this writes that file from LANRURUGI_GEOIP_ACCOUNT_ID/
# LANRURUGI_GEOIP_LICENSE_KEY (a free MaxMind account's own credentials — see
# https://www.maxmind.com/en/geolite2/signup) each container start, then runs it once. Silently
# skipped (not a fatal error) when either variable is unset — a deployment that never opted into
# geo data gets a server with no geo lookups, not a boot failure. `/var/lib/GeoIP` is a real
# directory in the image (created below), not required to be a mounted volume — an operator who
# wants the database to survive a container recreate without re-downloading it can mount one there,
# but it isn't required for this to work at all.
if [ -n "$LANRURUGI_GEOIP_ACCOUNT_ID" ] && [ -n "$LANRURUGI_GEOIP_LICENSE_KEY" ]; then
  cat > /etc/GeoIP.conf <<EOF
AccountID $LANRURUGI_GEOIP_ACCOUNT_ID
LicenseKey $LANRURUGI_GEOIP_LICENSE_KEY
EditionIDs GeoLite2-City
EOF
  if geoipupdate -d /var/lib/GeoIP; then
    echo "geoip: GeoLite2-City database ready"
  else
    echo "geoip: geoipupdate failed — continuing without geo data" >&2
  fi
else
  echo "geoip: LANRURUGI_GEOIP_ACCOUNT_ID/LANRURUGI_GEOIP_LICENSE_KEY not set — skipping, no geo data will be recorded"
fi

lanrurugi-server "$@" &
APP_PID=$!

shutdown() {
  kill -TERM "$APP_PID" 2>/dev/null
  wait "$APP_PID" 2>/dev/null
  kill -TERM "$REDIS_PID" 2>/dev/null
  wait "$REDIS_PID" 2>/dev/null
}
trap shutdown TERM INT

# Whichever of the two exits first ends the container — a crashed Redis with the app still
# spinning (or vice versa) isn't a state worth staying up in. Polls both PIDs via `kill -0` rather
# than `wait -n` (a bashism unavailable in Debian's `/bin/sh`, which is dash) so either process
# dying is noticed promptly, not just whichever `wait` happened to be given.
while kill -0 "$APP_PID" 2>/dev/null && kill -0 "$REDIS_PID" 2>/dev/null; do
  sleep 1
done
# Wait on whichever actually died so the container exit status reflects the real failure, instead
# of blocking on the still-alive half (a crashed Redis with the app alive would otherwise keep the
# container up indefinitely).
if ! kill -0 "$APP_PID" 2>/dev/null; then
  wait "$APP_PID" 2>/dev/null
else
  wait "$REDIS_PID" 2>/dev/null
fi
EXIT_CODE=$?
shutdown
exit "$EXIT_CODE"
