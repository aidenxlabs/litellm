-- One-time upgrade of a database created before a credential could carry an upstream address.
-- Run it once, with every gateway stopped and after a full backup:
--   psql -X "<database URL>" -f scripts/upgrades/2026-12-30-credential-address.sql
-- Everything happens in one transaction: a failed step leaves the database as it was, and psql exits
-- with a code other than 0. The result is the schema of `scripts/schema.sql` with the hash below.
-- To go back to the previous gateway, with every gateway stopped (the stored addresses are lost):
--   BEGIN;
--   ALTER TABLE credentials DROP CONSTRAINT credentials_base_url_owner, DROP COLUMN base_url;
--   UPDATE schema_meta SET schema_sha256 = '4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f' WHERE id = 1;
--   COMMIT;
\set ON_ERROR_STOP on
\set old_sha256 '4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f'
\set new_sha256 '0e503fb2f1f37636e2213d230f6ba198ca573a26818eca71fbe172b57e5e9941'

BEGIN;
-- A report or a backup may still hold a lock on these tables: give up instead of queueing behind it.
SET LOCAL lock_timeout = '10s';

-- 1. A gateway that still runs was checked against the previous schema. Its sessions are named
--    `litellm_...`. Only a database at the previous schema is changed; a second run stops here.
DO $$
DECLARE
  connected text;
BEGIN
  SELECT string_agg(DISTINCT application_name, ', ' ORDER BY application_name) INTO connected
    FROM pg_stat_activity
   WHERE datname = current_database() AND pid <> pg_backend_pid() AND application_name LIKE 'litellm\_%';
  IF connected IS NOT NULL THEN
    RAISE EXCEPTION 'a gateway is still connected (%); stop every gateway first, nothing was changed', connected;
  END IF;
END
$$;
SELECT set_config('upgrade.old_sha256', :'old_sha256', true), set_config('upgrade.new_sha256', :'new_sha256', true) \g /dev/null
LOCK TABLE schema_meta IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
  found text;
BEGIN
  SELECT schema_sha256 INTO found FROM schema_meta WHERE id = 1;
  IF found IS DISTINCT FROM current_setting('upgrade.old_sha256') THEN
    RAISE EXCEPTION 'schema_meta holds %, this upgrade needs %; nothing was changed',
      COALESCE(found, 'no hash'), current_setting('upgrade.old_sha256');
  END IF;
END
$$;

-- 2. The column is added last, where a new installation has it too.
ALTER TABLE credentials ADD COLUMN base_url text,
  ADD CONSTRAINT credentials_base_url_owner CHECK (base_url IS NULL OR (allowed_provider IS NOT NULL AND owner_user_id IS NULL));

-- 3. The hash the new gateway checks when it starts.
UPDATE schema_meta SET schema_sha256 = current_setting('upgrade.new_sha256') WHERE id = 1;
COMMIT;
