-- One-time upgrade of a database created before removed memberships were kept (`past_memberships`).
-- Run it once, with every gateway stopped and after a full backup:
--   psql -X "<database URL>" -f scripts/upgrades/2026-12-31-past-memberships.sql
-- Everything happens in one transaction: a failed step leaves the database as it was, and psql exits
-- with a code other than 0. The result is the schema of `scripts/schema.sql` with the hash below.
\set ON_ERROR_STOP on
\set old_sha256 '0e503fb2f1f37636e2213d230f6ba198ca573a26818eca71fbe172b57e5e9941'
\set new_sha256 '376f4f9cc2d71ae44fb474569acc3df6cef64876eb5ec0409ed772a492cd70ca'

BEGIN;
-- A report or a backup may still hold a lock on these tables: give up instead of queueing behind it.
SET LOCAL lock_timeout = '10s';

-- 1. A gateway that still runs would remove memberships while they are copied. Its sessions are named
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

-- 2. The table, its index and the trigger that fills it from now on.
CREATE TABLE past_memberships (
  id uuid PRIMARY KEY, user_id uuid NOT NULL, org_id uuid NOT NULL, team_id uuid, project_id uuid,
  removed_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX past_memberships_user ON past_memberships (user_id);
CREATE FUNCTION litellm_past_membership_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO past_memberships (id, user_id, org_id, team_id, project_id)
  VALUES (OLD.id, OLD.user_id, OLD.org_id, OLD.team_id, OLD.project_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER memberships_past_row AFTER DELETE ON memberships
  FOR EACH ROW EXECUTE FUNCTION litellm_past_membership_row();

-- 3. The memberships removed before, as far as the operations billed to them still tell. An operation
--    names the team and the project of its key, not those of the membership: a membership used in more
--    than one team was one of the organization, so it gets no team and only who may read the
--    organization sees its spend. Only the membership of a project administrator has a project, and an
--    operation does not tell the role: none gets one, or the administrators of a project would see all
--    that a member of the team spent. `removed_at` is the last use, the removal itself was not
--    recorded. Memberships whose operations were all archived cannot be told and stay without a row.
INSERT INTO past_memberships (id, user_id, org_id, team_id, removed_at)
SELECT o.membership_id,
       (array_agg(o.user_id ORDER BY o.event_at DESC, o.id DESC))[1],
       (array_agg(o.org_id ORDER BY o.event_at DESC, o.id DESC))[1],
       CASE WHEN count(DISTINCT o.team_id) = 1 THEN (array_agg(o.team_id))[1] END,
       max(o.event_at)
  FROM billing_operations o
 WHERE o.membership_id IS NOT NULL AND o.user_id IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM memberships m WHERE m.id = o.membership_id)
 GROUP BY o.membership_id;

-- 4. The hash the new gateway checks when it starts.
UPDATE schema_meta SET schema_sha256 = current_setting('upgrade.new_sha256') WHERE id = 1;
COMMIT;
