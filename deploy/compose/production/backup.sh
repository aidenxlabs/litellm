#!/usr/bin/env bash
# Dumps the gateway database in custom format and removes dumps older than the retention.
set -Eeuo pipefail
umask 077

backup_dir=/srv/litellm/backup
retention_days=14
stamp="$(date --utc +%Y%m%dT%H%M%SZ)"
target="$backup_dir/litellm-$stamp.dump"

cd "$(dirname "${BASH_SOURCE[0]}")"
docker compose exec -T -u postgres pg-primary pg_dump --format=custom --dbname=litellm > "$target.partial"
mv "$target.partial" "$target"
find "$backup_dir" -name 'litellm-*.dump' -mtime +"$retention_days" -delete
find "$backup_dir" -name 'litellm-*.dump.partial' -mtime +1 -delete
