-- One-time repair of the scheduled exports an earlier gateway stopped: its delivery loop took them for
-- destinations of events, found no driver that sends events to them and left them `misconfigured`.
-- Run it once, with every gateway stopped and after a full backup:
--   psql -X "<database URL>" -f scripts/upgrades/2027-01-02-finops-exports.sql
-- Everything happens in one transaction: a failed step leaves the database as it was, and psql exits
-- with a code other than 0. The schema and its hash stay as they are. It lists what it restored; a
-- second run changes no row.
-- A restored export starts `backfill_days` before today. For earlier days raise that setting of the
-- destination (at most 31) before the gateways are stopped.
\set ON_ERROR_STOP on

BEGIN;
-- A report or a backup may still hold a lock on these tables: give up instead of queueing behind it.
SET LOCAL lock_timeout = '10s';

-- 1. A gateway that still runs may be the earlier one, which would stop the exports again. Its
--    sessions are named `litellm_...`.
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

-- 2. Only the kinds that run on a schedule, and only what was stopped for the missing driver: an
--    export stopped for any other reason (a key it lacks, a schedule it cannot read) still waits for
--    its administrator, and so does a destination of events whose kind has no driver.
UPDATE integration_cursors c
   SET state = 'active', last_error = NULL, consecutive_failures = 0,
       next_attempt_at = LEAST(c.next_attempt_at, now()), breaker_state = 'closed',
       breaker_window_start = NULL, breaker_window_total = 0, breaker_window_failed = 0
  FROM integrations i
 WHERE i.id = c.integration_id
   AND i.kind IN ('focus','vantage','mavvrik','ternary','cloudzero','datadog_cost_management')
   AND c.state = 'misconfigured'
   AND c.last_error = 'permanent batch failure: no_driver'
RETURNING i.id, i.kind, i.name;
COMMIT;
