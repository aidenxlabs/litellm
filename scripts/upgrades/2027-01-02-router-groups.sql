-- One-time addition of the model group of every router profile that has none: a request reaches a
-- profile only through a model group, and an earlier gateway made the profile alone.
-- Run it once, with every gateway stopped and after a full backup:
--   psql -X "<database URL>" -f scripts/upgrades/2027-01-02-router-groups.sql
-- Everything happens in one transaction: a failed step leaves the database as it was, and psql exits
-- with a code other than 0. The schema and its hash stay as they are. It lists the groups it made and
-- then the profiles that still have none; a second run changes no row.
-- A new group of the platform is granted to nobody: grant it to the organizations that may use it.
\set ON_ERROR_STOP on

BEGIN;
-- A report or a backup may still hold a lock on these tables: give up instead of queueing behind it.
SET LOCAL lock_timeout = '10s';

-- 1. A gateway that still runs may be the earlier one, which would make more profiles without a group.
--    Its sessions are named `litellm_...`.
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

-- 2. An audit row names its target as the management API does: 26 digits of five bits.
CREATE FUNCTION pg_temp.shown(id uuid) RETURNS text LANGUAGE sql IMMUTABLE AS $$
  SELECT string_agg(substr('0123456789ABCDEFGHJKMNPQRSTVWXYZ', 1 + substring(b.bits FROM 1 + 5 * n FOR 5)::bit(5)::int, 1), '' ORDER BY n)
    FROM (SELECT B'00' || ('x' || replace(id::text, '-', ''))::bit(128) AS bits) b, generate_series(0, 25) n
$$;

-- 3. The group has the name and the owner of its profile, as a profile made now gets it, with its audit
--    row and a new configuration revision of its owner. A name that another group of the owner or a
--    group of the platform answers to, by an alias too, stays with that group: the group of an
--    organization would take the requests that reach the platform's today. A name with `*` is a
--    pattern and names no router.
WITH made AS (
  INSERT INTO model_groups (id, owner_org, name, kind, router_profile_id)
  SELECT gen_random_uuid(), p.owner_org, p.name, 'smart_router', p.id
    FROM router_profiles p
   WHERE p.deleted_at IS NULL AND strpos(p.name, '*') = 0
     AND NOT EXISTS (SELECT 1 FROM model_groups g WHERE g.router_profile_id = p.id AND g.deleted_at IS NULL)
     AND NOT EXISTS (SELECT 1 FROM model_groups g
                      WHERE g.deleted_at IS NULL
                        AND (g.owner_org IS NULL OR g.owner_org = p.owner_org)
                        AND (g.name = p.name OR p.name = ANY (g.aliases)))
  RETURNING id, owner_org, name
), audited AS (
  INSERT INTO audit_log (id, actor_kind, actor_id, action, target_kind, target_id, org_id, details)
  SELECT gen_random_uuid(), 'system', 'upgrade_router_groups', 'model_group.create', 'model_group',
         pg_temp.shown(id), owner_org, jsonb_build_object('name', name)
    FROM made
), bumped AS (
  UPDATE config_revision r SET revision = r.revision + 1, updated_at = now()
   WHERE EXISTS (SELECT 1 FROM made m WHERE m.owner_org IS NOT DISTINCT FROM r.org_id)
)
SELECT m.name AS made, o.name AS organization
  FROM made m LEFT JOIN organizations o ON o.id = m.owner_org
 ORDER BY o.name NULLS FIRST, m.name;

-- 4. What is left, and what has the name: rename the profile or the other group, then run this again.
SELECT p.name AS still_without_a_group, o.name AS organization,
       CASE WHEN strpos(p.name, '*') > 0 THEN 'the name is a pattern'
            WHEN EXISTS (SELECT 1 FROM model_groups g
                          WHERE g.deleted_at IS NULL AND g.owner_org IS NOT DISTINCT FROM p.owner_org
                            AND (g.name = p.name OR p.name = ANY (g.aliases)))
            THEN 'another model group of its owner has the name'
            ELSE 'a model group of the platform has the name'
       END AS because
  FROM router_profiles p LEFT JOIN organizations o ON o.id = p.owner_org
 WHERE p.deleted_at IS NULL
   AND NOT EXISTS (SELECT 1 FROM model_groups g WHERE g.router_profile_id = p.id AND g.deleted_at IS NULL)
 ORDER BY o.name NULLS FIRST, p.name;
COMMIT;
