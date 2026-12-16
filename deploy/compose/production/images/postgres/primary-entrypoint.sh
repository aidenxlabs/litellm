#!/usr/bin/env bash
# Creates the cluster, the roles and the gateway database on first start, then runs the primary.
set -Eeuo pipefail
umask 077

: "${PGDATA:?PGDATA is not set}"

if [ ! -s "$PGDATA/PG_VERSION" ]; then
  seed="$PGDATA.seed"
  rm -rf "$seed"
  mkdir -p "$(dirname "$PGDATA")"
  initdb --pgdata="$seed" --username=postgres --pwfile=/run/secrets/postgres_superuser_password \
    --auth-local=peer --auth-host=scram-sha-256 --encoding=UTF8 --locale=en_US.UTF-8 --data-checksums
  # The setup server listens only on a private socket, so the health check, which uses the default
  # socket, does not report the primary as up before the configured server runs.
  setup_socket="$(mktemp -d)"
  pg_ctl --pgdata="$seed" --options="-c listen_addresses='' -c unix_socket_directories='$setup_socket'" --wait start
  psql --no-psqlrc --set=ON_ERROR_STOP=1 --host="$setup_socket" --username=postgres --dbname=postgres <<'SQL'
\set gateway_password `cat /run/secrets/postgres_gateway_password`
\set replication_password `cat /run/secrets/postgres_replication_password`
CREATE ROLE gateway LOGIN PASSWORD :'gateway_password' IN ROLE pg_monitor;
CREATE ROLE replicator LOGIN REPLICATION PASSWORD :'replication_password';
CREATE DATABASE litellm OWNER gateway;
CREATE EXTENSION IF NOT EXISTS pg_stat_statements;
SQL
  pg_ctl --pgdata="$seed" --mode=fast --wait stop
  rmdir "$setup_socket"
  mv "$seed" "$PGDATA"
fi

exec postgres \
  -c config_file=/etc/postgresql/postgresql.conf \
  -c hba_file=/etc/postgresql/pg_hba.conf
