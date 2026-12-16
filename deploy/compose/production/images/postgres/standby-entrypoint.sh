#!/usr/bin/env bash
# Seeds the standby from the primary when its data directory holds no cluster, then starts it.
set -Eeuo pipefail
umask 077

: "${PGDATA:?PGDATA is not set}"
primary_host=pg-primary
slot=pg_standby
passfile=/var/lib/postgresql/.pgpass
conninfo="host=$primary_host port=5432 user=replicator passfile=$passfile"

printf '%s:5432:*:replicator:%s\n' "$primary_host" "$(cat /run/secrets/postgres_replication_password)" > "$passfile"

if [ ! -s "$PGDATA/PG_VERSION" ]; then
  seed="$PGDATA.seed"
  rm -rf "$seed"
  mkdir -p "$(dirname "$PGDATA")"
  pg_receivewal --dbname="$conninfo" --no-password --slot="$slot" --create-slot --if-not-exists
  pg_basebackup --dbname="$conninfo" --no-password --pgdata="$seed" \
    --wal-method=stream --slot="$slot" --checkpoint=fast --progress
  touch "$seed/standby.signal"
  mv "$seed" "$PGDATA"
fi

exec postgres \
  -c config_file=/etc/postgresql/postgresql.conf \
  -c hba_file=/etc/postgresql/pg_hba.conf \
  -c "primary_conninfo=$conninfo application_name=$slot" \
  -c "primary_slot_name=$slot" \
  -c shared_buffers=2GB \
  -c effective_cache_size=3GB
