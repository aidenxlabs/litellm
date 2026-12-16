# Test environment

The test suite runs against real local services (no mocks). Run everything through the single
entry point: `cargo test --profile release-fast --test test_suite`.

## Required services

| Service | Requirement |
|---|---|
| PostgreSQL | >= 15 (local: 16). Shared instance, socket `/tmp`, port 5432. |
| Redis | 7.x (>= 7.0), single node, no password (or a password only inside `services.redis_url`). Local: Homebrew 8.10.3 accepted; tests use only Redis 7.0 commands; production target 7.2 (adr_007). |
| Redis Cluster (optional) | 7.x, >= 3 primaries, for cluster tests. |
| libpq CLI | `psql`, `createdb`, `dropdb` on `PATH` (Homebrew: `/opt/homebrew/opt/libpq/bin`). |
| sqlx-cli | 0.9.1, matching the `sqlx` crate (`cargo install sqlx-cli --version =0.9.1 --no-default-features --features postgres,rustls`). |

## Settings file (ruling 248)

The suite reads its settings from `tests/test_suite/test-env.toml`, never from environment variables
(global rule 15, rulings 40 and 248). Git ignores the file: copy `tests/test_suite/test-env.example.toml`,
which documents every key and its default, and set this machine's values. Without the file every setting is
unset and the mode is `local`. A file that does not parse, an unknown key or a `[live]` name that is not an
upper-case setting name fails every test that reads the settings; it is never taken as unset, and the error
names the line and the key, never a value. `xtask db-reset` and `xtask sqlx-prepare` read
`services.pg_admin_url` from the same file. `litellm_test_suite::env::settings()` is the one entry of the
suite and `xtask::db::TestSettings::load` the one parser.

The standard run is the plain command: `cargo test --profile release-fast --test test_suite` (no variable
in front of it).

| Key | Example / meaning |
|---|---|
| `mode` | `"local"` (default), `"release"` or `"record"`. `local` skips a test whose live settings are missing and records it in `skipped.tsv`; `release` and `record` fail it. |
| `network` | `true` enables tests that need outbound network (default `false`). The SDK half (`sdk::*_parsed`, `*_402`, `*_401`, `*_400_names_param`) needs it plus `node` and `npm`: without them it is skipped per E-LIVE-1 (recorded in `skipped.tsv` as `missing: network`), and release and record runs must set it. It installs the locked official SDKs into `tests/test_suite/sdk` with `npm ci --ignore-scripts` and sends only test keys to the local test gateway. |
| `browser` | `true` enables the Playwright browser tests of the console (default `false`), see "Console browser tests". |
| `[services] pg_admin_url` | `"postgres:///litellm_rust_test?host=/tmp&port=5432&user=litellm_rust"` — points at the dedicated maintenance database `litellm_rust_test` (never the `postgres` database). Required. |
| `[services] redis_url` | `"redis://127.0.0.1:6379"`. Required. |
| `[drills] pg_client_bin_dir` | Directory of `pg_dump` and `pg_restore` for the drills, see "Disaster recovery drill settings". |
| `[live] <NAME>` | The live settings by name (the tables below): credentials, endpoints, models and switches of the live, recorded and drill cases. A test whose names are not all present is skipped in `local` mode and fails in `release` and `record` mode. |

A strict release run does not read the machine file directly: `xtask release-gate` writes the machine
settings with `mode = "release"` to `test-env.run.toml` in the profile directory it builds the suite into
(`<target>/release/`, owner-only), every suite executable reads that file first when it exists in its own
profile directory (the parent of `deps/`), and the gate removes it when the run ends. Runs of other profiles
(`release-fast`) never see it, and the machine file is not changed.

Not settings, and still read from the environment by name and call in `xtask strict-scan`'s
`ENV_ALLOWLIST`: cargo's own variables (`env!("CARGO_MANIFEST_DIR")` at compile time, `CARGO_MANIFEST_DIR`
under `cargo run`, `CARGO_TARGET_DIR` and `RUST_TEST_THREADS`, read by cargo and libtest themselves), the
process context a test hands to the child processes it starts after `env_clear` (`PATH`, `HOME`), and the
environment under test: the variables a test sets for its own child process (the `secret://env` backend
cases, the child role selector), what the product hands the stand-in CLI and MCP processes, and the per-run
values the harness hands its `node`, vitest and Playwright children (base URL, key, seed).

### `[live]` settings

| Name | Example / meaning |
|---|---|
| `LITELLM_TEST_REDIS_CLUSTER_URLS` | Optional comma-separated cluster node URLs. |
| Cloud credential settings | Defined by the AWS / GCP / Azure / secret-backend tests (Tasks 12, 16, 17). |
| `LITELLM_TEST_PG_FAILOVER_ADMIN_URL` | P2 live (Task 9, 21): admin URL of a disposable PostgreSQL instance a test may restart through `LITELLM_TEST_PG_FAILOVER_CMD`. Never the shared instance. |
| `LITELLM_TEST_PG_FAILOVER_CMD` | P2 live: command that triggers the PostgreSQL failover/restart for that disposable instance. |
| `LITELLM_TEST_REDIS_FAILOVER_CMD` | P2 live: command that triggers the Redis primary switch of a disposable Redis (never the shared one). |
| `LITELLM_BENCH_*` | P2 live (Task 9, 11): benchmark driver parameters (`billing_probe`, `bench_hot_account`); see each task. |
| `LITELLM_TEST_PKCS11_MODULE` | P6 live (Task 11): path of the PKCS#11 module (for example `libsofthsm2.so`). |
| `LITELLM_TEST_PKCS11_TOKEN_LABEL` | P6 live: label of the token holding the Ed25519 test key. |
| `LITELLM_TEST_PKCS11_PIN` | P6 live: user PIN of that token. |
| `LITELLM_TEST_PKCS11_KEY_LABEL` | P6 live: `CKA_LABEL` of the Ed25519 key pair (non-extractable, sensitive private key). The `xtask::license::pkcs11_*` cases create it, and the refusal keys labelled `<label>-exportable`, `-p256`, `-no-public` and `-bad-point`, on the token when missing; see "PKCS#11 token (SoftHSM2, ruling 271)". |
| `LITELLM_TEST_KEYCLOAK_URL` | P6 live (Task 1, 20, 21, 23, 28, 30): base URL of a locally running Keycloak 26.x (JDK 21), for example `http://127.0.0.1:8180`. Used by `keycloak::KeycloakAdmin`. |
| `LITELLM_TEST_KEYCLOAK_ADMIN_USER` | P6 live: administrator of the `master` realm (admin REST, `admin-cli` password grant). |
| `LITELLM_TEST_KEYCLOAK_ADMIN_PASSWORD` | P6 live: password of that administrator. Never printed or logged. |
| `LITELLM_TEST_MCP_PUBLIC_URL` | P7 live (Task 10): URL of a public streamable HTTP MCP server that needs no authentication. Used by `infra_mcp::upstream::live_public_server_roundtrip` through `UrlPolicy::public_only`. |
| `LITELLM_TEST_IDP_EXCHANGE_URL`, `LITELLM_TEST_IDP_CLIENT_ID`, `LITELLM_TEST_IDP_CLIENT_SECRET`, `LITELLM_TEST_IDP_SUBJECT_TOKEN` | P7 live (Task 14): RFC 8693 token exchange endpoint of an Okta or Entra tenant, the client credentials of the gateway's registration there and a subject token to exchange. All four are needed by `infra_mcp::oauth::live_okta_or_entra_token_exchange`. Optional: `LITELLM_TEST_IDP_AUDIENCE`, and `LITELLM_TEST_IDP_PROFILE=entra_obo` to run the on-behalf-of profile instead of RFC 8693. Never printed or logged. |
| `LITELLM_TEST_DOCKER` | P7 live (Task 35, register G18): `1` when a Docker daemon is reachable and the container back-end cases may run. Read by the two `sandbox_runner::backends::docker_*` live cases. The Docker back-end is waived for this launch and refused at start (ruling 95, 2026-12-06), so with the setting present those cases fail on the waiver until follow-up D8 builds the back-end. |
| `LITELLM_TEST_K8S_KUBECONFIG` | P7 live (Task 35, register G19): path of a kubeconfig for a disposable namespace. Read by the two `sandbox_runner::backends::kubernetes_*` live cases. The Kubernetes back-end is waived for this launch and refused at start (ruling 95, 2026-12-06), so with the setting present those cases fail on the waiver until follow-up D8 builds the back-end. |

Missing `[services]` settings fail the test. Missing `[live]` settings skip the test in `local` mode and
fail it in `release`/`record` mode.

## PostgreSQL role and database rules

- Role `litellm_rust`: LOGIN and CREATEDB only; not superuser, not CREATEROLE.
- The maintenance database `litellm_rust_test` is used only to run `createdb`/`dropdb`. It does
  not match the owned-name pattern and tests must never drop it.
- Tests create and drop only databases named
  `^litellm_rust_[0-9a-f]{8}_(dev|tpl|t_[0-9a-z]{26})$` (`litellm_rust_<workspace tag>_dev|tpl|t_<ulid>`;
  the tag is the first 8 hex digits of the SHA-256 of the canonical workspace path).
  `xtask::db::assert_owned_name` refuses every other name; no other database is ever read,
  modified or dropped.
- Each `TestDb` is handed to a background drop queue when it goes out of scope (four workers end
  the role's own sessions, then `dropdb --if-exists`), so a test never waits for the checkpoint
  `DROP DATABASE` forces. The queue does not outlive the process: the first `TestDb` of a process
  queues every case database of its workspace whose ULID is more than one hour old.
- `TestDb::fresh(case)` takes a clone of the template (`..._tpl`) that holds `scripts/schema.sql`
  from up to four clones two background workers keep ready, or clones on the test thread when none
  is ready; the first call in a process rebuilds the template. `TestDb::empty(case)` creates an
  empty database. `TestDb::pool()` returns a pool of at most two connections.
- The template rebuild lock is a `Mutex` inside one process. Run the suite as a single process
  (`cargo test`, not nextest, which starts one process per test and races on the template).
- `cargo run --profile release-fast -p xtask -- db-reset <dev|tpl>` drops and recreates the dev or
  template database from `scripts/schema.sql`.
- `cargo run --profile release-fast -p xtask -- sqlx-prepare [--check]` regenerates (or verifies)
  the `.sqlx/` offline metadata against the dev database.

## Redis rules

Every test key lives under `lgwtest:<workspace tag>:<case>:<ulid>:`. `TestRedis` removes its own
prefix on drop (`SCAN MATCH` + `UNLINK`); no other key is touched.

## `dist/test_suite/skipped.tsv`

Each test process truncates it on first use and then appends one `<test>\tmissing: A,B` line per
skipped live test. It therefore lists only the skips of the current run. A skip in `local` mode is
not a pass.

## PostgreSQL connection budget

The shared server needs `max_connections = 300` (Homebrew `postgresql.conf`, restart required);
other projects use it too. Rules:

- `TestDb::pool()` uses `max_connections = 2`.
- Test `PgPools` always use `litellm_test_suite::pg::test_pool_sizes()`, which returns a
  `PoolSizes` of auth 1, admission 2, admin 1, jobs 1, analytics 1 (`min_connections` stays 1).
  That is about 6 connections per test, plus one LISTEN and one lock connection. Server subprocess test configs use the same small
  `[postgres.pools]` values.
- Heavy tests take a slot of a bounded pool as their first statement:
  `let _heavy = litellm_test_suite::pg::heavy_slot();`. At most `pg::HEAVY_SLOTS` (3) heavy tests
  run at once, next to the other tests. Heavy are `server::*`, `app::config_reload::*`,
  `app::scheduler::*`, `app::kek_rotation::*`, `app::dek_shred::*`, `app::catalog_refresh::*`,
  `infra_postgres::jobs::*`, `infra_postgres::billing::concurrency::*`,
  `app::billing::{recovery,crash}::*`, `app::jobs_p2::*`, `app::admission::e2e::*`, `bench*`,
  `app::async_jobs::executed_batch::fifty_thousand_lines_admit_in_bounded_shards`, and
  every case that starts child processes (a `litellm-server`, a drill probe, the sandbox runner
  harness, `node`/`npm` or vitest). The guard returns its slot on drop, also on a panic. Slots
  are granted in arrival order, so no waiting test is starved; a libtest thread waits blocked for
  its slot.
- The exclusive group takes every slot (`let _heavy = litellm_test_suite::pg::heavy_exclusive();`)
  and never overlaps another heavy test: `e2e::drills::*` (kill and restart servers, a Redis and a
  PostgreSQL of their own, RTO/RPO bounds), `bench::*` and `bench_g3::*` (throughput and latency
  measurements), and the heavy cases that assert an upper time bound under load:
  `app::admission::e2e::{ticket_drop_cleans_permits, cancelled_admission_compensates_redis}`,
  `app::billing::recovery::no_takeover_within_ttl_after_pg_recovery`,
  `server::p8_wiring::all_destinations_down_does_not_change_request_latency_or_readiness`.
  A heavy case that is timing sensitive, binds a fixed port, changes process-global state or
  kills processes it does not own joins this group.
- `infra_telemetry::platform_otel::panic_text_with_sql_connection_string_and_internal_host_is_not_sent`
  installs a process-wide panic hook and stays in its own `#[serial(panic_hook)]` group.
- All other PG tests run in parallel. Measured at 11 threads (2026-12-03): one test database holds
  up to 22 connections and `api_http::*` alone peaks at 175, so the budget is threads × 22 plus
  headroom, which 300 covers on an 11-CPU machine. With three heavy slots (2026-12-09, two full
  runs, `pg_stat_activity` sampled every 5 s) the whole server peaked at 172 and 160.
- On `too many clients`, rerun with `RUST_TEST_THREADS=4`.

## Server subprocess tests

The suite runs prebuilt binaries as child processes. Build them before the suite, in one command:
`cargo build --profile release-fast -p litellm-server -p litellm-infra-documents -p litellm-cli -p litellm-sandbox-runner -p xtask`
(`litellm-server`, `litellm-pdf-worker`, `litellm`, `sandbox-runner`, `xtask`).

`server::*` runs the prebuilt `target/release-fast/litellm-server` (the suite must not depend on
the server crate); `litellm_test_suite::server::binary_path()` fails with `StaleBinary` when a file
in a crate the server links (its normal and build dependencies in `cargo metadata`), the root
`Cargo.toml`, `Cargo.lock` or `scripts/schema.sql` is newer than the binary.
`xtask::replay::replay_scan_binary_exits_nonzero_on_a_hit_without_echoing_it` runs the prebuilt
`target/release-fast/xtask` with the same check over the crates `xtask` links, `Cargo.toml` and
`Cargo.lock` (`server::prebuilt_binary`); the test never builds it itself. `xtask sqlx-prepare` touches the crate roots of the crates that use the
`sqlx` macros (`crates/server/src/main.rs` among them), so build the binary after it. Each child gets only the
environment the test passes (PostgreSQL URL and KEK by `secret://env/...` reference), a `TestDb::fresh` database, the
test's Redis key prefix and loopback port 0 for the HTTP and metrics listeners unless the test fixes
them (the kernel picks the ports; `ServerProcess::port` and `metrics_port` read the bound ports
from the child's `http_listening` and `metrics_listening` lines); it is killed and reaped when its
`ServerProcess` is dropped, before the database (declare the `ServerProcess` after the `TestDb`).

## Fault-injection helpers (own resources only)

- `pg::terminate_own_backends(db, application_name)` terminates only backends of `db` itself
  (`datname = current_database()`, `usename = current_user`, matching `application_name`,
  never its own session) and refuses unless the connected database is the owned `db`.
- `TestDb::close_to_new_connections()` sets `CONNECTION LIMIT 0` on the owned case database over
  one held connection and terminates every other backend of the current role in it (same
  filters); `ClosedDb::reopen()` lifts the limit. Refuses for any other database and for a
  superuser role (the limit would not bind it).
- `redis::kill_client(redis, id)` issues `CLIENT KILL ID <id>` for a connection the test opened
  (id from `CLIENT ID`); `redis::unlink_case_keys(redis)` deletes only keys under the case's own
  `lgwtest:<wstag>:...` prefix via `SCAN MATCH` + `UNLINK`. Never `KEYS`, `FLUSHDB`, `FLUSHALL`,
  `SCRIPT FLUSH`, `CONFIG SET` or `CLIENT KILL` by address/type/user.
- `spans::SpanCapture::install()` captures closed-span fields on the current thread. Any other
  thread-local capture (for example an fmt subscriber writing to a `LogBuf`) is installed with
  `spans::set_thread_default(subscriber)`, never `tracing::subscriber::set_default` or
  `with_default`: it pins a process-wide dispatcher so a callsite first hit on another test
  thread cannot cache `never` interest and drop the capture's events.

## Keycloak realm and browser rules (P6)

- `KeycloakAdmin::connect(case)` returns `None` and records `case` in `skipped.tsv` when the three
  Keycloak `[live]` settings are missing in `local` mode; in `release`/`record` mode it fails.
- Every case works in its own realm `lgwtest-<workspace tag>-<case>` (case lowercased, every
  character outside `[a-z0-9]` replaced by `-`) and ends with an explicit `Realm::delete().await`.
  A `Realm` dropped undeleted only logs a WARN with the realm name left behind. Only realms with
  that prefix are ever created or deleted; the `master` realm is only read for the admin token.
- Keycloak is reached only on loopback (`127.0.0.0/8`, `::1`); `UrlPolicy` refuses every other
  internal address.
- `browser::Browser` follows redirects by hand (at most 10 hops), keeps cookies per host and can
  reach only the networks passed to `Browser::new`. Pages and downloads are untrusted data and are
  capped at 4 MiB.
- License test keys (`fixtures/license/test_keys.toml`) are test-only and public. They are never
  referenced from `crates/` or `xtask/` and `TrustedKeys::embedded()` must not contain them
  (`harness::test_keys_sign_and_verify`, `xtask license-keys --check`).
## MCP gateway and sandbox-runner (plan P7)

The environment has no external MCP server, no IdP credentials, no Docker daemon and no Kubernetes
cluster, so the protocol peers below are local, written by the tests, and sit in `tests/test_suite/`
only (plan decision D2, a narrow exception: they speak a protocol, they never return a provider's
business response, and they claim nothing about the bytes a real peer sends):

- `mcp_fixture::FakeMcpUpstream`: an rmcp streamable HTTP server with the tools `echo`, `whoami`,
  `emit`, `slow`, `elicit`, `sample`, `readonly`; protocol version, transport, authentication
  requirement and session behavior are configurable. `bin/stdio_mcp_fixture.rs` is the rmcp stdio
  server used by the runner cases.
- `oauth_fixture::FakeOAuthServer`: RFC 8414, 9728, 7591, 6749, 7523 and 8693 metadata and
  endpoints for upstream-OAuth and authorization-server cases; it can serve hostile metadata and a
  signed id_token. Cases that can run on Keycloak run on it too when it is configured.
- `runner_harness`: a sandbox-runner started inside the test process over a real PostgreSQL
  schema `sandbox`, a private CA and real mutual TLS. The `local` back-end is real; `docker` and
  `kubernetes` are tested only as manifest generators (register G18, G19).

Rules for these cases:

- Multi-instance session cases (`infra_mcp::sessions`, `http_mcp::sessions`) run several
  `GatewaySessionManager` instances in one process on separate loopback ports over the real Redis,
  each case under its own `lgwtest:<wstag>:...` key prefix. They cannot show process death or a
  real SIGTERM; `fault_injection` cases (plan Task 42, in `tests/test_suite/suite/infra_mcp/fault_injection.rs`, merged in the tree at 989c3bd317, not yet run there) start `litellm-server`
  processes through `ServerProcess` and kill only processes the case started.
- Redis Cluster cases (`infra_redis::mcp::cluster_*`, `infra_mcp::sessions::s1_to_s8_on_redis_cluster`)
  need `LITELLM_TEST_REDIS_CLUSTER_URLS`; without it they skip in `local` mode and fail in
  `release`/`record` mode.
- Keycloak cases of the upstream OAuth client (`infra_mcp::oauth::keycloak_*`) use the Keycloak
  realm rules of the previous section. The OAuth server in the gateway is covered against
  `FakeOAuthServer` and a local fake IdP only; Okta and Entra cases are the `LITELLM_TEST_IDP_*` row
  above.
- The `sandbox` schema privilege case needs a test account with `CREATEROLE`; without it the case
  skips and is recorded in `skipped.tsv`.
- `sandbox_runner` resource limits (rlimit through the `exec-limited` helper) are enforced on Linux
  only. On any other host `sandbox_runner::backends::resource_limits_are_enforced_on_linux`
  records a skip (`missing: a Linux host`) in `local` mode and fails in `release`; it is never
  counted as passed. It needs the built `sandbox-runner` binary.

## Ollama (plan Task 32, E-LIVE-1)

The `*_live` cases of `infra_providers::ollama` and `e2e::ollama` run against a real Ollama named
by `LITELLM_TEST_OLLAMA_URL` (base URL, no `/v1`), `LITELLM_TEST_OLLAMA_MODEL` (a chat model that
the price catalog lists) and, for `embeddings_live`, `LITELLM_TEST_OLLAMA_EMBED_MODEL`. Without
them, `mode = "local"` skips the case and records it in `skipped.tsv`; `release` and
`record` fail it. The URL's host must be reachable under `[http.egress] allow_private_cidrs`
(the cases allow the URL's own IP, or `127.0.0.0/8` for a host name).

`fake_ollama::FakeOllama` is a local server for the cases that must run everywhere (narrow D2
exception): its replies are written by the tests, to drive the adapter's mapping and bounds, the
pipeline's settlement and the process's drain through a real socket. It claims nothing about the
bytes a real Ollama sends.

## Pinned Hugging Face tokenizers (plan P5 Task 6)

`infra_tokenizer::p5_hf` reads the pinned `gpt2/tokenizer.json` committed under
`fixtures/tokenizer/hf` (source, licence and SHA-256 in `fixtures/tokenizer/hf/gpt2/SOURCE.md`,
ruling 270). The cases need no setting and run in every mode.

## Console browser tests (plan P10 Task 45)

`console_e2e::*` drive `console/e2e/*.spec.ts` with Playwright's Chromium against a gateway
process that serves `console/dist`. They need `browser = true`, `network = true`,
`node`, `npm` and the browser: `cd console && npx playwright install chromium` (only Chromium,
into `~/Library/Caches/ms-playwright`). Without them `mode = "local"` skips the cases
and records `missing: browser,playwright_browsers` in `skipped.tsv`; `release` and
`record` fail them.

## Disaster recovery drill settings

The live drills in `e2e::drills` (runbook: `docs/release/dr-drills.md`) skip in `local` mode and fail in
`release` mode when their `[live]` settings are missing. Files hold the secrets, never the settings.

| `[live]` name | Meaning |
|---|---|
| `LITELLM_TEST_DRILL_GATEWAY_URL`, `LITELLM_TEST_DRILL_CANARY_BODY`, `LITELLM_TEST_DRILL_CANARY_KEY_FILE` | The drill gateway and its billed canary request (key read from a file). |
| `LITELLM_TEST_DRILL_DB_URL`, `LITELLM_TEST_DRILL_ATTESTATION`, `LITELLM_TEST_DRILL_CONFIRM` | The drill database (`litellm_drill_<suffix>`), the attestation file and the database name again. |
| `LITELLM_TEST_DRILL_GATEWAY_CONFIG` | Bootstrap configuration of the drill gateway, checked with `check-config`. |
| `LITELLM_TEST_DRILL_LOAD_CMD`, `LITELLM_TEST_DRILL_RTO_SECS`, `LITELLM_TEST_DRILL_SETTLE_SECS` | Optional: background load command (must `exec`), frozen RTO in seconds, settle window in seconds. |
| `LITELLM_TEST_REDIS_CLUSTER_URLS`, `LITELLM_TEST_REDIS_FAILOVER_CMD` | The Redis Cluster drill (disposable cluster only). |
| `LITELLM_TEST_PREVIOUS_SERVER_BIN` | Absolute path of the `litellm-server` binary of the previous release, for the binary swap drill. |

The local drills need `redis-server`, `pg_dump` and `pg_restore`. A missing binary is a recorded skip in
`local` mode and a failure in `release` mode. `redis-server` is taken from `PATH`. `pg_dump` and `pg_restore` are
taken from `pg_client_bin_dir` in the `[drills]` table of the settings file `tests/test_suite/test-env.toml`, or
from `PATH` when that key or the file is absent. They must be of the
test server's major version (a newer client writes settings an older server refuses, for example
`transaction_timeout`); the dump and restore drills check this first and fail naming the program and both versions.
On a Homebrew machine with a PostgreSQL 16 server, set it to `/opt/homebrew/opt/postgresql@16/bin`.

## Vault live cases (OpenBao, ruling 256)

`infra_secrets::live_vault_cyberark::vault_{token_auth_reads_kv2_field,approle_auth_reads_kv2_field,missing_path_is_not_found,missing_field_is_not_found}`
run against a local OpenBao dev server (Homebrew `openbao`, `/opt/homebrew/opt/openbao/bin/bao`, v2.7.3). As with
PostgreSQL and Redis the tests only read its address and never start it. The token and the AppRole secret id are
`secret://env/` bootstrap credentials of the product (design §8.13): the test reads them from `[live]` and hands
them to the product only in a child run of itself (`litellm_test_suite::process::relay_to_child`), never through
the test process's environment.

1. Start the dev server in its own terminal (in-memory, lost on exit; the root token id is a local value, keep it
   only in the ignored `test-env.toml`):
   `bao server -dev -dev-listen-address=127.0.0.1:8200 -dev-root-token-id=<token>`
2. Log the CLI in and seed one KV v2 secret (dev mode mounts KV v2 at `secret/`):
   `bao login -address=http://127.0.0.1:8200 <token>`, then
   `bao kv put -address=http://127.0.0.1:8200 -mount=secret litellm-test password=<value>`.
3. For the AppRole case: `bao auth enable -address=http://127.0.0.1:8200 approle`; write a policy file with
   `path "secret/data/litellm-test" { capabilities = ["read"] }` and load it with
   `bao policy write -address=http://127.0.0.1:8200 litellm-test <file>`;
   `bao write -address=http://127.0.0.1:8200 auth/approle/role/litellm-test token_policies=litellm-test`;
   read `bao read -address=http://127.0.0.1:8200 auth/approle/role/litellm-test/role-id` and
   `bao write -address=http://127.0.0.1:8200 -f auth/approle/role/litellm-test/secret-id`.
4. In `tests/test_suite/test-env.toml` set `[live]` `LITELLM_TEST_VAULT_ADDR = "http://127.0.0.1:8200"`,
   `LITELLM_TEST_VAULT_TOKEN`, `LITELLM_TEST_VAULT_MOUNT = "secret"`, `LITELLM_TEST_VAULT_PATH = "litellm-test"`,
   `LITELLM_TEST_VAULT_FIELD = "password"`, `LITELLM_TEST_VAULT_EXPECTED = "<value>"`, and for AppRole
   `LITELLM_TEST_VAULT_ROLE_ID`, `LITELLM_TEST_VAULT_SECRET_ID`.
5. Run `cargo test --profile release-fast --test test_suite infra_secrets::live_vault_cyberark::vault_`.

Remove the `LITELLM_TEST_VAULT_*` keys (or comment them) when the dev server is not running: with the keys present
and no server the cases fail instead of skipping.

## PKCS#11 token (SoftHSM2, ruling 271)

The `xtask::license::pkcs11_*` cases drive `Pkcs11Signer` against a real SoftHSM2 token (Homebrew
`softhsm` 2.7.0, module `/opt/homebrew/lib/softhsm/libsofthsm2.so`). Neither the product code nor the
suite sets or reads `SOFTHSM2_CONF`: when that variable is unset, `libsofthsm2` itself reads
`$HOME/.config/softhsm2/softhsm2.conf` and only then `/opt/homebrew/etc/softhsm/softhsm2.conf` (both
paths are compiled into the library). The per-user file keeps the test token outside the repository
and leaves the Homebrew file untouched.

One-time setup (the PINs live only in an owner-only file outside the repository and in the git-ignored
`test-env.toml`; never commit them or the token directory):

```sh
mkdir -p ~/.config/softhsm2 ~/.config/litellm-test/softhsm2/tokens
chmod 700 ~/.config/litellm-test ~/.config/litellm-test/softhsm2 ~/.config/litellm-test/softhsm2/tokens
cat > ~/.config/softhsm2/softhsm2.conf <<EOF
directories.tokendir = $HOME/.config/litellm-test/softhsm2/tokens
objectstore.backend = file
objectstore.umask = 0077
log.level = ERROR
slots.removable = false
slots.mechanisms = ALL
library.reset_on_fork = false
EOF
PIN=$(openssl rand -hex 8); SO_PIN=$(openssl rand -hex 8)
umask 077; printf 'user_pin = "%s"\nso_pin = "%s"\n' "$PIN" "$SO_PIN" > ~/.config/litellm-test/softhsm2/pins.toml
softhsm2-util --init-token --free --label litellm-test --so-pin "$SO_PIN" --pin "$PIN"
softhsm2-util --show-slots   # a slot whose token label is litellm-test
```

Then set in `[live]` of `tests/test_suite/test-env.toml`:

```toml
LITELLM_TEST_PKCS11_MODULE = "/opt/homebrew/lib/softhsm/libsofthsm2.so"
LITELLM_TEST_PKCS11_TOKEN_LABEL = "litellm-test"
LITELLM_TEST_PKCS11_PIN = "<user_pin from pins.toml>"
LITELLM_TEST_PKCS11_KEY_LABEL = "litellm-license-test"
```

`softhsm2-util` cannot generate key pairs and an imported key is never `CKA_ALWAYS_SENSITIVE` /
`CKA_NEVER_EXTRACTABLE`, so the cases generate their keys on the token themselves (`cryptoki`,
`C_GenerateKeyPair` in a user session) when a label is missing; later runs reuse them. No OpenSC
`pkcs11-tool` is needed. Labels, all under `LITELLM_TEST_PKCS11_KEY_LABEL`:

| Label | Key | Case |
|---|---|---|
| `<label>` | Ed25519, `CKA_SENSITIVE=true`, `CKA_EXTRACTABLE=false` | the signing and verifying cases |
| `<label>-exportable` | Ed25519, `CKA_SENSITIVE=false`, `CKA_EXTRACTABLE=true` | `ExportableKey` |
| `<label>-p256` | ECDSA P-256 (not `CKK_EC_EDWARDS`) | `KeyLookup`, found 0 |
| `<label>-no-public` | Ed25519 private key, public key only a session object | `KeyLookup` of the public key |
| `<label>-bad-point` | Ed25519 private key and a public key whose `CKA_EC_POINT` holds 16 bytes | `BadPublicKey` |

PKCS#11 login state is per process and token, so the cases hold one lock while they use the token.
`Pkcs11Signer` keeps every module it loads loaded and initialized for the life of the process: cryptoki
never calls `C_Finalize` and unloads the module with its last context, after which SoftHSM2's OpenSSL
thread-exit destructor points into unmapped memory and the next exiting thread that used the module
crashes the process (SIGSEGV in `_pthread_tsd_cleanup`, seen on 2026-12-15 in the full suite).
A host without the settings skips them in `local` mode (rows in `docs/parity/live_debts.toml`, group
G13). To start over, `softhsm2-util --delete-token --token litellm-test` and run the setup again.
