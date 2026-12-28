-- One-time upgrade of a database created before the license system was removed (ADR 056).
-- Run it once, with every gateway stopped and after a full backup:
--   psql -X "<database URL>" -f scripts/upgrades/2026-12-28-remove-license.sql
-- Everything happens in one transaction: a failed step leaves the database as it was, and psql exits
-- with a code other than 0. The result is the schema of `scripts/schema.sql` with the hash below.
\set ON_ERROR_STOP on
\set old_sha256 '3091d1f830931c8bf611fccbd21bb6b254af54855f81bd002e78cf96f80e55f6'
\set new_sha256 '4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f'

BEGIN;
-- A report or a backup may still hold a lock on these tables: give up instead of queueing behind it.
SET LOCAL lock_timeout = '10s';

-- 1. A gateway that still runs would lose the tables it uses. Its sessions are named `litellm_...`.
--    Only a database at the previous schema is changed; a second run stops here.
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

-- 2. An empty subscription means every event, so a destination that asked for license events only
--    would start to receive all of them. The operator deletes it or gives it other events first.
DO $$
DECLARE
  listed text;
BEGIN
  SELECT string_agg(format('%s (%s)', id, name), ', ' ORDER BY id) INTO listed
    FROM integrations WHERE event_kinds <> '{}' AND event_kinds <@ ARRAY['license'];
  IF listed IS NOT NULL THEN
    RAISE EXCEPTION 'these destinations subscribe to license events only: %; delete them or give them other events, nothing was changed', listed;
  END IF;
END
$$;

-- 3. Rows that hold a removed value. `audit_log` is left as it is.
UPDATE integrations SET event_kinds = array_remove(event_kinds, 'license') WHERE 'license' = ANY (event_kinds);
DELETE FROM event_outbox WHERE kind = 'license';
DELETE FROM event_log WHERE kind = 'license';
DELETE FROM integration_dlq WHERE event->>'kind' = 'license';
DELETE FROM alert_routes WHERE alert_type IN ('license_expiring','license_grace','license_over_limit','license_lapsed',
  'license_clock_rollback','license_feature_blocked','license_feature_skipped','license_usage_drift');
DELETE FROM alert_silences WHERE matcher->>'alert_type' IN ('license_expiring','license_grace','license_over_limit','license_lapsed',
  'license_clock_rollback','license_feature_blocked','license_feature_skipped','license_usage_drift');
DELETE FROM alert_deliveries WHERE result IN ('rerouted_unlicensed','email_events_unlicensed');
UPDATE integration_cursors SET state = 'active' WHERE state = 'deferred_unlicensed';
UPDATE integration_gaps SET reason = 'retention' WHERE reason = 'deferred_evicted';
DELETE FROM job_runs WHERE job_name IN ('license_clock_tick','license_state_record','license_usage_reconcile','entitlement_sweeper');

-- 4. The constraints, the claim index and the tables. `event_log` hands its constraint to its partitions.
ALTER TABLE event_outbox DROP CONSTRAINT event_outbox_kind_check,
  ADD CONSTRAINT event_outbox_kind_check CHECK (kind IN ('usage','usage_failed','budget_alert','key_lifecycle','admin_audit','uncertain_backlog',
    'failed_tracking_spend','contract_overage','end_user_capacity','ops','identity','guardrail_verdict','alert','mcp','request_end',
    'external_log'));
ALTER TABLE event_log DROP CONSTRAINT event_log_kind_check,
  ADD CONSTRAINT event_log_kind_check CHECK (kind IN ('usage','usage_failed','budget_alert','key_lifecycle','admin_audit','uncertain_backlog',
    'failed_tracking_spend','contract_overage','end_user_capacity','ops','identity','guardrail_verdict','alert','mcp','request_end',
    'external_log'));
ALTER TABLE integration_cursors DROP CONSTRAINT integration_cursors_state_check,
  ADD CONSTRAINT integration_cursors_state_check CHECK (state IN ('active','stalled','misconfigured'));
DROP INDEX integration_cursors_claim;
CREATE INDEX integration_cursors_claim ON integration_cursors (next_attempt_at) WHERE state = 'active';
ALTER TABLE integration_gaps DROP CONSTRAINT integration_gaps_reason_check,
  ADD CONSTRAINT integration_gaps_reason_check CHECK (reason IN ('retention'));
ALTER TABLE alert_routes DROP CONSTRAINT alert_routes_alert_type_check,
  ADD CONSTRAINT alert_routes_alert_type_check CHECK (alert_type IN ('*','llm_exceptions','llm_too_slow','llm_requests_hanging','budget_alerts','spend_reports',
    'failed_tracking_spend','user_spend_thresholds','user_spend_anomalies','db_exceptions','daily_reports','cooldown_deployment',
    'new_model_added','model_deprecation_warnings','outage_alerts','region_outage_alerts','fallback_reports','new_virtual_key_created',
    'virtual_key_updated','virtual_key_deleted','new_team_created','team_updated','team_deleted','new_internal_user_created',
    'internal_user_updated','internal_user_deleted','mcp_tool_description_blocked','mcp_pinned_tools_changed','integration_misconfigured','integration_stalled',
    'guardrail_unavailable','scim_change_guard_tripped','request_log_write_failing','break_glass_used','job_failed','kek_rotation_blocked',
    'uncertain_backlog','ops_alert_channel_down','key_rotated','appended_spec_attestation_breached','cel_expression_refused','rate_limit_compensation_failed',
    'ratelimit_degraded','mcp_server_credential_rejected','sandbox_runner_unavailable','contract_overage'));
ALTER TABLE alert_deliveries DROP CONSTRAINT alert_deliveries_result_check,
  ADD CONSTRAINT alert_deliveries_result_check CHECK (result IN ('delivered','failed','circuit_open','channel_unavailable','no_driver','rate_limited',
    'email_event_disabled','already_delivered'));
DROP TABLE license_usage, license_state, license_clock, license_revocations, licenses, deployment_identity;

-- 5. The hash the new gateway checks when it starts.
UPDATE schema_meta SET schema_sha256 = current_setting('upgrade.new_sha256') WHERE id = 1;
COMMIT;
