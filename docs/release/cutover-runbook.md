# Cut-over runbook

Status. This is a draft written ahead of the final system. [用户裁定 2026-12-05：ruling 58] The parity freeze is 2026-12-31 and the cut-over day is 2027-01-29 (`T-0`); the dated calendar is in `docs/release/replay-schedule.md`. The maintenance window and the notification channel are not given yet. Times below stay relative (`T-90` means 90 days before the cut-over day) with the calendar date added where the calendar fixes one. Every command that depends on work from a later phase is marked with the phase that delivers it and has not been checked against running code. A step marked "confirm" must be verified against the delivered command before the runbook is accepted. Nothing in this file is a promise that the command exists today.

Principles from design section 13. There is no Python system to fall back to. The cut-over is one way, and after it no Python LiteLLM instance, image, deployment configuration or operations script remains. There is no data migration and no historical data (plan decision D9), so the first production use is the new system. Rollback exists only inside the Rust system (plan decision D8).

## Roles and audit

Every privileged step names the role that performs it and the check that proves it left an audit row. The `master_key` is a break-glass credential only. After the bootstrap it is disabled unless the bootstrap configuration sets `break_glass = true`, every use writes an audit row and raises an alert, and it never calls inference.

| Role | Used for |
|---|---|
| `platform_admin` | organizations, teams, models, credentials, capability switches, configuration versions, resolving uncertain operations |
| `billing_admin` | resolving uncertain operations when explicitly delegated, reading billing operations |
| Operator | deployment, probes, drain, configuration check, KEK rotation (infrastructure access, no admin API role needed) |

The audit check after any admin step is one query by an operator with database access.

```
SELECT at, actor_kind, action, target_kind, target_id FROM audit_log WHERE at >= '<step start>' ORDER BY at;
```

Expected result. One row per privileged action in the step, with `actor_kind` of `user` or `key`. A row with `actor_kind = 'master_key'` during normal steps means break-glass was used and is a finding, not a pass.

## T-90 to T-1, preparation

1. Parity freeze, 2026-12-31 (T-29). Record `D_freeze` and stop taking new upstream capabilities into the gate. Expected result is a dated entry in `docs/superpowers/live-acceptance-register.md` or the release notes (confirm where the team keeps it).
2. Recording window, from 2026-12-31 to 2027-01-21 (`D_cut` 2027-01-29 minus 72 hours minus `T_review` 5 days, rulings 58 and 66; calendar in `docs/release/replay-schedule.md`). Expected result is a dated table in that file (present since 2026-12-05) and every batch inside the window.
2a. Version bump and release candidate freeze, before the first benchmark run and the first drill of items 3 and 4. [用户裁定 2026-12-06：ruling 90] Set `[workspace.package] version` to `1.0.0` (the `litellm-client` crate, the CLI and the server move together, plan decision D11, task 39b) and commit it; that commit is the release candidate source tip. Benchmarks, drills, the rehearsal and the final gate all run on this tip, so their records stay valid (`artifacts_valid`: later commits touch only artifact paths). Any later source change, the bump included, makes them stale and they are run again. Expected result is `version_ga` true in every later gate report.
3. Benchmark environment, verdict by 2027-01-27 (T-2) on the release candidate source tip. Provision the adr_007 topology and run G1 to G9 three times each. Expected result is a `docs/bench/results/<date>/verdict.toml` with every gate `pass` and `environment = "conforming"`.
4. Drills, by 2027-01-27 (T-2), on the release candidate source tip. Run the disaster recovery drills in `docs/release/dr-drills.md` (P12 Part D) and the staging rehearsal in `docs/release/rehearsal-procedure.md`. Expected result is a committed drill record and a committed rehearsal record on the release candidate source tip.
5. Keycloak and Ollama backfill, starting by 2027-01-22 (`D_cut` minus `T_live` 7 days, ruling 66) and every live debt environment in place by 2027-01-25. The user decided these live cases must be verified before cut-over, so "not installed" is not accepted as not applicable. Expected result is those cases green in the strict run.
6. Nightly canary, counted from 2027-01-25 (72-hour families) and 2027-01-21 (7-day families). Expected result is at least the latest canary directory inside the freshness window (72 hours, or 7 days for asynchronous families).
7. Final gate, 2027-01-28 (T-1). Run `xtask release-gate --profile cutover --out dist/release --images <tar>... --rehearsal-run <dir> --rc-report <file> --runs <dir>...`. Expected result is exit code 0 and a report under `docs/release/rc/<date>/`. Any non-zero exit postpones the cut-over.

## Setting up the new system

The new system starts empty, so everything below is created through the delivered interfaces. The commands come from the P10 admin API and console, and the P11 CLI and Terraform provider (all marked confirm). This runbook only refers to them.

1. Check the bootstrap configuration without any connection. `litellm-server check-config <file>`. Expected result is exit code 0.
2. Initialize the schema, only on an empty database. The `db init` command is delivered by P11 (confirm). The Helm `db-init` job runs on first install only, and upgrades never run DDL. Expected result is `litellm-server schema-hash` printing the hash the binary was built for, equal to the database.
3. Start the instances and wait for readiness. `GET /health/ready` returns 200 with every check listed as ready on every instance. Expected result is 200 on all instances before any traffic.
4. Bootstrap the first `platform_admin` with `POST /admin/v1/bootstrap` using the `master_key`, then confirm break-glass is off. Expected result is one audit row for the bootstrap and `bootstrap_state` holding one row.
5. As `platform_admin` create the organizations, teams, models and credentials. Expected result is one audit row per created object, checked with the query above.
6. Internal gray period. Internal tenants use only the new system. Expected result is no uncertain operation backlog (see abort criteria) and G9 clean.

## Abort criteria before the point of no return

The cut-over is aborted, with no traffic switched, when any of these holds. This is not a rollback to Python.

- Any stage of `xtask release-gate --profile cutover` fails.
- The staging rehearsal failed or its record is missing or stale.
- The gray period shows an undecided operation backlog, meaning `GET /admin/v1/billing-operations?state=uncertain` returns rows older than the on-call threshold, or any non-terminal operation older than 10 minutes with no fault injected.
- G9 fails on the release candidate.

After an abort, fix the cause, rerun the affected gates on the new source tip and schedule a new window.

## The point of no return

The point of no return is the moment clients are switched to the new entry point (their base URL and keys). Everything before it can be aborted without side effects for clients. Everything after it is handled with the rollbacks below.

## T-0, the window

Each step has one action and one expected result.

1. Announce the window on the notification channel (U9, not given yet). Expected result is a posted message with the window and the on-call contacts.
2. Stop any trial Python LiteLLM instance in this same window. Expected result is no Python LiteLLM process or container running in any environment. The proof is recorded in the cleanup step.
3. Last gate check. `GET /health/ready` on every instance and `GET /health/backlog` as an operator. Expected result is 200 and `in_flight_requests` and `rejected_requests` as expected for an idle new system.
4. Switch clients to the new entry point. This is the point of no return. Expected result is the first real request answered with a 2xx and counted in `litellm_requests_total`.
5. Watch for 30 minutes. Expected result is no alert from the baseline in `docs/parity/alert_baseline.toml` and no uncertain operation older than the on-call threshold.
6. Declare the cut-over done in the notification channel and start the on-call period.

## Rollback inside the Rust system

There are three layers, used in this order.

Capability switch. A newly launched capability (a provider family, an endpoint family, smart routing, guardrails) can be switched off alone in the bootstrap configuration. Use this first when one capability misbehaves. Action is to change the setting and restart or reload as the configuration documents. Expected result is the capability refused with its documented error and every other capability unaffected. Audit check with the query above.

Configuration revert. Configuration and routing policy changes are versioned and audited, so a bad change is reverted to the last known good version through the admin API (confirm the revert route when P10 lands). Expected result is `litellm_config_snapshot_revision` on every instance equal to the reverted revision and `litellm_config_snapshot_age_seconds` small.

Version rollback. Roll back to the previous Rust version. A binary can run against the same schema version as its neighbor, so a rollback inside one schema version is a redeploy. A rollback across a schema change follows the backup, rebuild and restore flow of design section 9 and is a maintenance event of its own. Expected result is `GET /health/ready` 200 on every instance and `litellm-server schema-hash` equal to the database.

Rolling restarts drain by connection type. Plain streams finish within `shutdown_grace` (default 30 seconds). Realtime and Responses WebSocket connections are settled on disconnect and clients reconnect. MCP sessions resume with `Last-Event-ID`. Background Responses keep running within `shutdown_grace` and are then cancelled and settled as partial evidence with the failure reason `gateway_shutdown`. Asynchronous job polling continues on another instance. Use `GET /health/drain` (operator or drain token) before stopping an instance and expect `status` `drained`. A `timeout` status with remaining requests means wait or investigate before the stop.

## Schema upgrade that removes the license tables

The version that no longer has a license system (`adr_056`) ships in two steps. The first step runs on the old schema and needs no window. The second step starts only on the upgraded schema and is a maintenance event of its own. This upgrade changes the database in place, in one transaction, instead of the backup, rebuild and restore flow of design section 9, because it only drops tables and narrows allowed values.

Before the window, with the gateways running:

1. Confirm that every instance runs the first step. Action is `litellm-server openapi admin` with the program of every instance. Expected result is no path that starts with `/admin/v1/license`. The schema hash cannot tell: the version before the first step has the same one.
2. Confirm the database. Action is `SELECT schema_sha256 FROM schema_meta`. Expected result is `3091d1f830931c8bf611fccbd21bb6b254af54855f81bd002e78cf96f80e55f6`.
3. Confirm the program of the second step. Action is `litellm-server schema-hash`. Expected result is `4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f`, the `new_sha256` of the upgrade script. With another value do not open the window: no instance would start after the upgrade. A database still at `3091d1f8…` that goes to a version with the credential address runs two scripts in the same window, this one and then that of "Schema upgrade that adds the credential address" below; the program it starts then has the hash of the second script, not the one above.
4. Check the configuration of every instance with that program. Action is `litellm-server check-config <file>`. Expected result is exit code 0.
5. Look for destinations that subscribe to license events only. Action is `SELECT id, name FROM integrations WHERE event_kinds <> '{}' AND event_kinds <@ ARRAY['license']`. Expected result is no row. Delete the listed destinations or give them other events in the console now: the upgrade stops while there is one.

In the window:

6. Drain and stop every gateway. Expected result is no gateway process and no session named `litellm_...` in `pg_stat_activity`.
7. Take a full backup and check that it can be listed with `pg_restore --list`. Record the row count and the sum of `cost` of `spend_events` and `spend_rollups`, and the row count of `audit_log`.
8. Run `psql -X "<database URL>" -f scripts/upgrades/2026-12-28-remove-license.sql`, with `psql` and as this one command only: another tool may commit each statement by itself. Expected result is exit code 0. On any error the transaction is rolled back and the database is as it was. The script stops by itself when a gateway is still connected, when the database is at another schema version, when a table stays locked for 10 seconds, and when item 5 would list a destination.
9. Verify. Expected result is `schema_meta.schema_sha256` equal to the hash of item 3, and the counts and sums of item 7 unchanged.
10. Start the second step on one instance, then on the others. Expected result is `GET /health/ready` 200 on every instance.

The first step does not start on the upgraded database, and the second step does not start on the old one. After item 8 the only way back is to restore the backup of item 7 and start the first step again.

## Schema upgrade that adds the credential address

A credential can now store an upstream address. The version that does this adds one nullable column and one check constraint to `credentials`, so it upgrades the database in place, in one transaction, instead of the backup, rebuild and restore flow of design section 9. It is a maintenance event: the new gateway refuses to start on the old schema, and the previous one on the new schema.

Before the window, with the gateways running:

1. Confirm the database. Action is `SELECT schema_sha256 FROM schema_meta`. Expected result is `4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f`. A database at the older value of "Schema upgrade that removes the license tables" follows "A database that still has the license tables" below.
2. Confirm the new program. Action is `litellm-server schema-hash`. Expected result is `0e503fb2f1f37636e2213d230f6ba198ca573a26818eca71fbe172b57e5e9941`, the `new_sha256` of the upgrade script. With another value do not open the window: no instance would start after the upgrade.
3. Check the configuration of every instance with that program. Action is `litellm-server check-config <file> --seed <seed file>`, the seed file being the one `[seed] path` of that configuration names; leave `--seed` out only where there is no `[seed] path`. Without `--seed` the seed file is not read, although the program reads and checks it at every start. Expected result is exit code 0. A `valkey` deployment of the seed file on an `http` or `https` address fails here and would stop the new gateway from starting: correct it in a copy, check the copy with `--seed`, and leave the file the instance reads as it is. The previous program does not accept `redis` or `rediss` there, so an instance that restarts before the window, or after going back, would not start.
4. Find the search tools that will use a new address. Action is the query below. Expected result is a list, noted down and possibly empty; see "What changes for what is already stored" for what to do with each row.

```sql
SELECT t.id, t.owner_org, t.name, t.provider, c.name AS credential, c.allowed_origins
  FROM search_tools t
  LEFT JOIN credentials c ON c.id = t.credential_id
 WHERE t.deleted_at IS NULL AND t.provider IN ('nimble', 'xai') AND t.params->>'api_base' IS NULL
 ORDER BY t.provider, t.name, t.id;
```

5. Find the deployments that have to be corrected by hand. Action is the query below. Expected result is a list, noted down and possibly empty; see "What changes for what is already stored" for what to do with each row.

```sql
SELECT id, owner_org, provider, upstream_model, endpoint->>'base_url' AS base_url
  FROM deployments
 WHERE deleted_at IS NULL
   AND ((provider = 'gigachat' AND endpoint->>'base_url' LIKE 'https://gigachat.devices.sberbank.ru/%')
     OR (provider = 'valkey' AND endpoint->>'base_url' ~ '^https?://')
     OR (provider = 'nvidia_riva' AND endpoint->>'base_url' ~ '^https?://grpc\.nvcf\.nvidia\.com(:|/|$)'
         AND COALESCE(params->'provider'->>'nvcf_function_id', '') !~ '[^[:space:]]'))
 ORDER BY provider, id;
```

In the window:

6. Drain and stop every gateway. Expected result is no gateway process and no session named `litellm_...` in `pg_stat_activity`.
7. Take a full backup and check that it can be listed with `pg_restore --list`. Record the row counts of `credentials` and `deployments`.
8. Run `psql -X "<database URL>" -f scripts/upgrades/2026-12-30-credential-address.sql`, with `psql` and as this one command only. Expected result is exit code 0. On any error the transaction is rolled back and the database is as it was. The script stops by itself when a gateway is still connected, when the database is at another schema version (a second run included), and when a table stays locked for 10 seconds.
9. Verify. Expected result is `schema_meta.schema_sha256` equal to the hash of item 2, the row counts of item 7 unchanged, and no row from `SELECT id FROM credentials WHERE base_url IS NOT NULL`.
10. Where item 3 needed a corrected copy of the seed file, keep the original aside and put the copy at `[seed] path`. Expected result is `litellm-server check-config <file> --seed <seed file>` exiting 0 on every instance. A seed file is imported only once: this changes no deployment the database already holds (those are the rows of item 5), and at start the new program logs `seed_ignored_db_initialized` because the file is not the imported one.
11. Start the new program on every instance. Expected result is `GET /health/ready` 200 on every instance.

### A database that still has the license tables

A database still at `3091d1f830931c8bf611fccbd21bb6b254af54855f81bd002e78cf96f80e55f6` runs both scripts in one window. The only program started is that of this version, and only one backup is taken, before any script. In this order:

1. Before the window: items 1, 2 and 5 of "Schema upgrade that removes the license tables", then items 2 to 5 above. Item 3 of that section does not apply, and its item 4 is item 3 above.
2. In the window: items 6 and 7 of that section, recording at item 7 also the row counts of `credentials` and `deployments`.
3. Item 8 of that section (the first script), then its item 9; the schema hash expected there is `4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f`.
4. Items 8 to 11 above. Item 10 of that section does not apply.

### Going back

Stop every gateway before any of this.

A database that was at `4f13ef8a…` has two ways back. Take the first one once the new gateway has served traffic: usage, spend records, keys and deployments written since the upgrade stay. Lost are the stored credential addresses and every `valkey` deployment on a `redis` or `rediss` address: those created since the upgrade, and also those that existed before it and were corrected from `http` or `https` afterwards. Create them again after going back, with an `http` or `https` address: the previous program takes no other there, and cannot call such a deployment.

1. Delete the `valkey` deployments saved with a `redis` or `rediss` address. The previous program does not load them, and its deployment list fails on them. Action is the statements below (they write no audit row). Expected result is one row for each such deployment from the query and the same ids from the update, possibly none; keep the rows of the query: they hold every setting that creating the deployments again takes. Before the gateways are stopped the same deployments can instead be deleted in the console: run the query alone first and keep its rows, because a deleted deployment is no longer listed and has lost its credential.

```sql
BEGIN;
SELECT id, owner_org, model_group_id, upstream_model, credential_id, endpoint->>'base_url' AS base_url,
       admin_state, weight, rpm, tpm, ptu_count, cost_per_ptu_per_hour, protocol, region, tags, params,
       lar1_type, subscription_account_id
  FROM deployments
 WHERE deleted_at IS NULL AND provider = 'valkey' AND endpoint->>'base_url' ~ '^rediss?://'
 ORDER BY id;
UPDATE deployments
   SET deleted_at = now(), updated_at = now(), version = version + 1, credential_id = NULL
 WHERE deleted_at IS NULL AND provider = 'valkey' AND endpoint->>'base_url' ~ '^rediss?://'
RETURNING id, owner_org, upstream_model, endpoint->>'base_url' AS base_url;
UPDATE config_revision SET revision = revision + 1, updated_at = now();
COMMIT;
```

2. Run the statements in the header comment of `scripts/upgrades/2026-12-30-credential-address.sql`. Expected result is `schema_meta.schema_sha256` equal to `4f13ef8a…` and no `base_url` column in `credentials`.
3. Where item 10 replaced the seed file, put the original back. Expected result is the file the previous program started with.
4. Start the previous program. Expected result is `GET /health/ready` 200 on every instance.

The second way restores the backup. It loses everything written after the backup was taken (usage and spend records, new keys, deployments and every other change), so take it only when the new gateway has taken no traffic or that loss is accepted.

1. Restore the backup of item 7 into an empty database. Expected result is `schema_meta.schema_sha256` and the row counts as before the window.
2. Put the original seed file back, as in item 3 of the first way.
3. Start the program that ran before the window. Expected result is `GET /health/ready` 200 on every instance.

A database that still had the license tables has only the second way, with the backup of item 7 of "Schema upgrade that removes the license tables" and the first step of that upgrade as the program. The statements in the header comment of the script do not apply to it: they lead to the schema between the two scripts, which that program does not start on.

### What changes for what is already stored

- Credentials get an empty address. Nothing else of them changes.
- Deployments keep the address they have, and a request URL that works today stays the same. Two that did not work are corrected. On the official Azure hosts (`.services.ai.azure.com`, `.openai.azure.com`, `.cognitiveservices.azure.com`) some addresses were turned into request URLs the vendor does not serve: a pasted path such as `/openai`, `/openai/v1`, `/models` or `/anthropic` stayed in front of the endpoint's own path, and `azure_ai` chat and embeddings on the root of an `.openai.azure.com` or `.cognitiveservices.azure.com` resource went to a path it does not have. They are now built as design section 7.4.7 describes. A `soniox` realtime session of a deployment on a regional host now goes to the session host of that region.
- A deployment on the old GigaChat address (`https://gigachat.devices.sberbank.ru/api/v1`) is not changed, and the vendor has retired that address: set it to `https://api.giga.chat/v1` by hand (item 5 lists it).
- A `valkey` deployment on an `http` or `https` address still loads and still cannot be called (item 5 lists it): once the new program runs, change it to `rediss://<host>:<port>`, without a path (`redis://` is called only for a gateway-wide deployment on a loopback address or a private network the outbound policy allows). Until then a change of its upstream model, credential or parameters is refused.
- An `nvidia_riva` deployment on NVIDIA's hosted service (host `grpc.nvcf.nvidia.com`) now needs the parameter `nvcf_function_id`, the NVCF function its calls are for. One saved without it (item 5 lists it) still loads, and can still be enabled, disabled and given another weight or limit. A change of its upstream model, credential or parameters, or of its address to another one on that host, is refused until the parameter is filled in, and a new deployment there is refused without it. Fill it in by hand; the previous program takes it too, so this can be done before the window.
- A `nimble` or `xai` search tool without `params.api_base` uses the new address at once, `https://api.nimbleway.com/v2` or `https://api.grok.com/v1`: it takes the default address at each call. The old hosts still answered when this was written. The gateway does not check the `allowed_origins` of a search tool's credential, neither when the tool is saved nor when it is called, so the call is not refused and the key goes to the new host even when the list names only the old one. Where the key may only go to the old host, set `params.api_base` of the tool to it (`https://sdk.nimbleway.com/v2`, `https://api.x.ai/v1`) before the window.

## Schema upgrade that keeps removed memberships

Spend is stored by membership. Until this version the row of a membership was deleted with it, and with the row the only link from a former member to what it spent. This version keeps removed memberships in `past_memberships`. The upgrade adds one table, one index and one trigger, and fills the table from the operations that are still there, in place and in one transaction. It is a maintenance event. A database that has not taken "Schema upgrade that adds the credential address" follows "A database without the credential address" below.

Before the window, with the gateways running:

1. Confirm the database. Action is `SELECT schema_sha256 FROM schema_meta`. Expected result is `0e503fb2f1f37636e2213d230f6ba198ca573a26818eca71fbe172b57e5e9941`.
2. Confirm the new program. Action is `litellm-server schema-hash`. Expected result is `376f4f9cc2d71ae44fb474569acc3df6cef64876eb5ec0409ed772a492cd70ca`, the `new_sha256` of the upgrade script. With another value do not open the window: no instance would start after the upgrade.

In the window:

3. Drain and stop every gateway. Expected result is no gateway process and no session named `litellm_...` in `pg_stat_activity`.
4. Take a full backup and check that it can be listed with `pg_restore --list`. Record the row count of `memberships` and the row count and the sum of `cost` of `spend_rollups`.
5. Run `psql -X "<database URL>" -f scripts/upgrades/2026-12-31-past-memberships.sql`, with `psql` and as this one command only. Expected result is exit code 0. On any error the transaction is rolled back and the database is as it was. The script stops by itself when a gateway is still connected, when the database is at another schema version, and when a table stays locked for 10 seconds.
6. Verify. Expected result is `schema_meta.schema_sha256` equal to the hash of item 2, and the counts and the sum of item 4 unchanged.
7. Start the new version on one instance, then on the others. Expected result is `GET /health/ready` 200 on every instance.

What the upgrade cannot restore: a membership whose operations were all archived before it stays unknown, and so does its spend by user. The memberships of an account that was merged into another before the upgrade stay with the merged account.

What the upgrade infers: the team of a membership that was removed before it. When all operations that are still there are of one team, the membership is taken to be of that team, and the administrators of that team see what it spent. A former administrator of the organization who used the keys of one team only is taken for a member of that team too. When the operations are of more than one team, only who may read the spend of the organization sees it. No project is recorded, so a former project administrator is not shown to the administrators of the project. To check the result, run `SELECT id, user_id, org_id, team_id, removed_at FROM past_memberships` before item 7, and set `team_id` to `NULL` where the team is wrong.

What the upgrade does not work out again: the summaries of the request log that were written before it. In them a request that was let through after midnight is on the day it arrived, audio tokens are missing from the input and the output, and a request does not have the cost of what was charged beside the call itself. The ledger is not affected.

The previous version does not start on the upgraded database. After item 5 the only way back is to restore the backup of item 4 and start the previous version again.

### A database without the credential address

A database at `4f13ef8a8cd46faf1062bdf3a6f04a7bcfa43aac1d81f6c8d55f9a4e4a60183f` runs `2026-12-30-credential-address.sql` and then this script in one window. The only program started is that of this version, and only one backup is taken, before any script. In this order:

1. Before the window: items 1 and 3 to 5 of "Schema upgrade that adds the credential address", with the program of this version, then item 2 above. Item 2 of that section does not apply: its hash is that of the schema between the two scripts, which this version does not start on.
2. In the window: items 6 and 7 of that section, recording at item 7 also the counts and the sum of item 4 above.
3. Items 8 and 9 of that section (the first script), then items 5 and 6 above.
4. Items 10 and 11 of that section.

A database that still has the license tables runs all three scripts in one window: steps 1 to 3 of "A database that still has the license tables" in that section, with item 2 above in place of its check of the program and with the counts and the sum of item 4 above recorded at the backup, and then steps 3 and 4 of the order above.

The only way back is the backup. The statements in the header comment of `2026-12-30-credential-address.sql` do not apply: they lead to a schema that no version starts on while `past_memberships` is there.

## Upgrade that repairs what the console could not do

This version makes settings work that were stored without an effect, and corrects answers of the management API. The schema and its hash stay as they are: `schema_meta.schema_sha256` is `376f4f9cc2d71ae44fb474569acc3df6cef64876eb5ec0409ed772a492cd70ca` before and after. Two scripts repair rows that earlier gateways left behind, so it is a maintenance event all the same.

**It deletes data that cannot be restored.** Until now only the days a team had set for itself deleted the bodies of the request log, and a body without one was kept for 30 days. The days the platform and an organization set in `request-logging` had no effect. From this version the shortest of the platform, the organization and the team decides, and a platform that has set nothing takes the designed 7 days. The first run of the deletion removes every body older than that. To keep bodies for 30 days, do item 1 before the window.

Before the window, with the gateways running:

1. Set the days bodies are kept. Action is to read `GET /admin/v1/settings/request-logging` and, where 7 days are not enough, to store `body_retention_days` with `PUT` on the same path, up to 30. Expected result is that `GET` shows the days you want on the platform and no organization shows fewer than it wants.
2. List the MCP servers that stop being reachable. A server of the platform that is in an access group of an organization no longer comes with that group: only a grant of the platform opens it. Action is `SELECT ag.owner_org, ag.id, ag.name, s.id, s.name FROM access_group_members m JOIN access_groups ag ON ag.id = m.access_group_id JOIN mcp_servers s ON s.id = m.mcp_server_id WHERE ag.owner_org IS NOT NULL AND s.owner_org IS NULL AND s.visibility = 'granted' AND s.deleted_at IS NULL AND NOT EXISTS (SELECT 1 FROM grants g WHERE g.mcp_server_id = s.id AND g.org_id = ag.owner_org)`. Grant each server that shall stay to its organization. A toolset of an organization that holds a server of the platform without a grant is refused with 422 `unknown_server` the next time it is saved: grant the server, or take it out.
3. List the models that become callable. A model in an access group is now given to whom the group is granted. Action is `SELECT ag.name AS access_group, mg.name AS model_group, g.org_id, g.team_id, g.project_id FROM grants g JOIN access_groups ag ON ag.id = g.access_group_id JOIN access_group_members m ON m.access_group_id = ag.id JOIN model_groups mg ON mg.id = m.model_group_id AND mg.deleted_at IS NULL LEFT JOIN teams t ON t.id = g.team_id LEFT JOIN projects p ON p.id = g.project_id WHERE mg.owner_org IS NOT DISTINCT FROM ag.owner_org AND (ag.owner_org IS NULL OR ag.owner_org = COALESCE(g.org_id, t.org_id, p.org_id)) ORDER BY 1, 2`. Take back each grant that shall not open its models.
4. Read the global routing defaults, `GET /admin/v1/settings/routing-defaults`. They are in force from this version, for every model group that leaves a section at the built-in default. The global fallbacks go for the model groups of the platform only. A model group cannot say that it wants the built-in default. Defaults that make the policy of a group invalid are logged as an error, and the group keeps its own policy.
5. Check who receives the text of requests. A logging destination that asks for content gets it from this version, where it got none until now: a destination of the platform from each organization whose consent names `content`, and a destination of an organization, a team or a key at once. An event that still waits is sent by the settings of the moment it goes out, so the text of earlier requests may go out too. Action is `SELECT scope, org_id, team_id, key_id, kind, name, content FROM integrations WHERE scope <> 'global' AND content <> 'none'`. Set `content` to `none` with `PATCH /admin/v1/integrations/{id}` where the text shall stay in the gateway.
6. Check the allowed harnesses of projects. `allowed_harnesses` of a project is in force from this version: another harness gets 403.
7. Check the alert settings of organizations. A mail that an organization switched off is no longer sent, by SMTP or by a SendGrid or Resend channel of the platform, and not to the fixed addresses of such a channel either. Budget thresholds that an organization set replace the designed 85, 95 and 100 percent: without 100 in the list there is no alert when the budget is used up. The alert of the soft limit stays.
8. Set how far back the scheduled exports start. Item 11 restores the exports an earlier gateway stopped, and a restored one starts `backfill_days` before today. For earlier days raise that setting of the destination, to 31 at most, with `PATCH /admin/v1/integrations/{id}`.

In the window:

9. Drain and stop every gateway. Expected result is no gateway process and no session named `litellm_...` in `pg_stat_activity`.
10. Take a full backup and check that it can be listed with `pg_restore --list`.
11. Run `psql -X "<database URL>" -f scripts/upgrades/2027-01-02-finops-exports.sql`. Expected result is exit code 0 and the list of the exports it restored: those of the kinds `focus`, `vantage`, `mavvrik`, `ternary`, `cloudzero` and `datadog_cost_management` that an earlier gateway stopped with `no_driver`. They run from this version.
12. Run `psql -X "<database URL>" -f scripts/upgrades/2027-01-02-router-groups.sql`. Expected result is exit code 0, the list of the model groups it made for router profiles that had none, and the list of the profiles that still have none because their name is taken or has a `*`. For a profile of an organization the name of a model of the platform is taken too: requests of the organization for that name keep going to the model. Grant each new group of the platform to the organizations that may use it. Each script runs in one transaction, stops by itself when a gateway is still connected, and changes no row when it is run again.
13. Start the new version on one instance, then on the others. Expected result is `GET /health/ready` 200 on every instance.

What changes for requests:

- A model group of one deployment is tried again as often as its retry policy says. The designed policy allows two more attempts for each class of error, so an upstream that keeps failing in one way gets three times the requests, and one that fails in a different way each time up to 11. The fallback answers later. In a group of several deployments those that failed are asked again once none is left that has not. A credential or an account that was refused is not asked again.
- A request without an output limit whose model group has no deployment left goes to its fallback instead of 402, and is charged there.
- `/v1/decisions`, `/v1/systemone` and `/v1/extraction` answer. The new section `[decisions]` of the configuration is optional: `max_images` 8, `max_image_bytes` 10 MiB, `max_total_bytes` 20 MiB.
- `gpt-image-1`, `gpt-image-1-mini`, `gpt-image-2`, `gpt-image-2.5-flare` and `gpt-image-2.5-sunburst` are let through under a hard budget. A request that names no size and no quality reserves the most it may cost, about 0.71 USD for an image of `gpt-image-2`.
- A chat request of user messages alone is searched for by the gateway too, where web search interception is on for its provider.
- The bodies of a request are redacted before they are cut to their length. `store_upstream_request` stores what is sent upstream, which takes storage wherever it was switched on before. A failed request is logged with the status of its last attempt. Redaction takes longer than before for a long body: while 64 MiB of bodies wait for it, a request is logged without its body and counted in `litellm_request_log_bodies_dropped_total`. A redaction pattern of an administrator reads up to 64 KiB more than is kept, so one that is tied to the end of the text no longer matches at the cut.
- The period of a detector and the threshold of a hanging request apply about a minute after they are stored, without a restart.

What changes in the management API:

- 503 becomes 409 for a stale version of a Claude Code plugin, for the deletion of a credential that is still in use, and for a rename of an organization, a team, an access group or a limit template to a name that is taken.
- 503 becomes 422 on `endpoint` for a connection test of an address that does not answer, and 400 `tools_unsupported` for the policy assistant with a model without tools. 400 becomes 422 on `limit_policy` for team defaults that do not hold. 202 becomes 409 `export_paused` for `POST /admin/v1/exports/{integration_id}/run` of an export that is paused or misconfigured: it was accepted and nothing ran.
- A logging policy that is refused names its member, `policy.retention_days`, `policy.max_content_bytes` or `policy.header_allowlist`, instead of `policy`. A memory over its limit is refused as `memory_too_large`, and one at its limit is stored.
- 404 may become 403 for a caller who may not add members to a team. `POST /admin/v1/prompts/convert-dotprompt` and `GET /admin/v1/search-tools/providers` are refused with 403 to a caller who may neither write prompts nor read search tools anywhere.
- `POST /admin/v1/agents/{id}/make-public` is gone. `PUT /admin/v1/agents/{id}/visibility` takes `{"visibility": "public"}` or `{"visibility": "private"}` with `If-Match`, and its audit action is `agent.set_visibility`.
- `GET /admin/v1/keys` lists keys that wait to be claimed too. `GET /admin/v1/tags` filters by `org_id`, which it ignored.
- A team alias names a model of the organization, or one that is granted to the organization, the team or a project of the team. Anything else is 400, an alias that is already stored included, the next time the aliases are written.
- A new router profile comes with a model group of its name. A name that is taken is 409, and the group is deleted before the profile.
- `public_skills_index` of an organization is off until an administrator of the platform switches it on. An archive that was downloaded before it is switched off may stay in a cache for an hour.
- The test of a logging destination sends one event to it, labelled `litellm-test` and without cost. The test of a mail channel sends one mail to whoever asked for it; with the master key it only connects and signs in. A test that is refused with 429 says in `Retry-After` when the next is allowed.

The previous version starts on the upgraded database, and it stops the scheduled exports again. The bodies of the request log that were deleted do not come back.

## After the cut-over

1. On-call mode runs for 14 calendar days. Thresholds in `docs/parity/alert_baseline.toml` switch from `threshold_normal` to `threshold_on_call`, which is half of the normal value, and the implementation team stays on call. Expected result is the on-call handbook in `docs/release/oncall-handbook.md` in use and a dated entry for the start and the end of the period.
2. Rotate the break-glass credential after the cut-over. Action is to replace `master_key` in the secret store and confirm break-glass is still disabled. Expected result is an audit row for the rotation and no `master_key` audit row afterwards.
3. Clean up. No Python LiteLLM instance, image, deployment configuration or operations script may remain anywhere. Record each environment in `docs/release/cleanup-attestation.toml` with the check date and the checker, and attach the output of `xtask zero-python` and of the image scan from P11 (`xtask zero-python --image <tar>`, confirm). Expected result is every environment listed and `xtask post-cutover-check` exiting 0. [用户裁定 2026-12-06：ruling 90] The attestation is not a cutover condition (it can only be written after the Python instances are gone); `xtask post-cutover-check` runs after T-0 and the launch is not closed until it passes.
4. Version. [用户裁定 2026-12-06：ruling 90] Nothing to do here: the bump to `1.0.0` happened before the release candidate tip was frozen (preparation item 2a). Check that the crate, the CLI and the server report the same version string.

## What the release gate computes

`xtask release-gate --profile cutover` computes the fields below, and the go-live checklist refers to them by name.

| Field | Meaning |
|---|---|
| `gates_green` | every gate stage passed |
| `no_open_rows` | no appendix A row is open |
| `artifacts_valid` | every artifact is valid for the source tip |
| `replay_fresh` | every replay cell is within 90 days |
| `bench_conforming` | benchmark verdicts are conforming and pass |
| `drills_recorded` | disaster recovery drills and the rehearsal are recorded |
| `live_debts_cleared` | no live acceptance debt remains |
| `python_free_path` | the zero Python scan passes |
| `version_ga` | the GA version rule holds |

[用户裁定 2026-12-06：ruling 90] `cleanup_attested` is no longer a release-gate field. The cleanup attestation is checked after T-0 by `xtask post-cutover-check`, which fails until `docs/release/cleanup-attestation.toml` is complete and blocks closing the launch.
