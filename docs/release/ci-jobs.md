# CI jobs for the strict release gate

The CI platform and runner are not chosen yet (plan decision OD-3, user question U1). This page only describes the four jobs and the commands they call, so any platform can run them. No platform configuration file exists, and none is added until the user names a platform.

Status of the commands. `xtask zero-python`, `xtask strict-scan`, `xtask release-gate` and `xtask replay-gate` are in the tree (`xtask/src/main.rs`). Until a platform is named, the jobs below are run by hand with the same commands.

## Rules that hold for every job

Every cargo command uses `--release`. The only test entry is `cargo test --release --test test_suite`. The runner is Linux x86_64, because the G7 and G8 samplers read `/proc` and the adr_007 baseline is a Linux topology.

A build must finish without warnings, with exactly one exception (user ruling 249, 2026-12-11): the macOS ld64 note on `litellm-server` `__eh_frame section too large (max 16MB) to encode dwarf unwind offsets in compact unwind table`, which cargo counts as 1 warning (lint `linker_messages`). It is a known platform linker note, not a rustc warning, has nothing to do with the correctness of the code and does not appear on the Linux release build. Any other warning, including any other linker message, still fails. The code, the linker flags (no `-no_compact_unwind`) and the panic strategy are not changed for it.

Nobody adds a parameter to `release-gate` to make a job pass. A failing job is fixed in the code, the recordings or the environment. A waiver goes through `docs/parity/waivers.toml` and its approver rules, never through a flag.

The coverage and advisory tooling is pinned to exact versions so two runs measure the same thing. The pinned version of `cargo-llvm-cov` is 0.9.4 (set 2026-12-27, to be installed on the release machine before the next run); 0.8.2, pinned before, does not find the test executables where Cargo 1.101 puts them, so the Coverage stage fails. The pinned version of `cargo-deny`, which the Static stage of `release-gate` runs as `cargo deny check advisories bans licenses` (ruling 165), is 0.22.3, the version installed on the release machine (recorded 2026-12-11); 0.18.4, pinned before, cannot parse the CVSS 4.0 entries of the advisory database. The `llvm-tools-preview` component is already listed in `rust-toolchain.toml`, so it follows the pinned toolchain channel. The platform job definition must install both from a downloaded file whose SHA-256 is checked, never from a piped remote script.

## strict-release

Runs once per cut-over attempt, on the commit that is proposed for release.

```
xtask release-gate --profile cutover --out dist/release --images <tar>... --rehearsal-run <dir> --rc-report <file> --runs <dir>...
```

It needs PostgreSQL and Redis (`[services]` of `tests/test_suite/test-env.toml`), every `[live]` setting listed in `tests/test_suite/ENVIRONMENT.md` in that file (ruling 248: settings come from the file, never from environment variables), the artifact directories of the canary runs, the runtime image tars to scan for Python (`--images`, ruling 164) and the directory with `list.txt` and `run.txt` of the `record` mode run of the staging rehearsal (`--rehearsal-run`, ruling 163). The `cutover` profile fails on any open row of appendix A, any stale artifact, any live debt and any missing rehearsal or drill record. It writes `dist/release/<run-id>/report.json`, which is committed as `docs/release/rc/<date>/report.json`, and exits non-zero on any failure.

## canary

Runs every night on the release candidate branch.

```
xtask release-gate --profile rc --out dist/release --images <tar>... --rehearsal-run <dir>
```

This is the same command that `strict-release` consumes, run in full. It runs the whole suite once in `release` mode, so a missing credential fails the run and there is no state where the canary is green while a live case is absent. The `rc` profile reports open rows and does not fail on them, but every structural problem still fails. A missing input of the replay gate (replay results, rehearsal record, `--rehearsal-run`) or a missing `--images` fails the run in both profiles (rulings 163 and 164). The artifact directory `dist/release/<run-id>/` holds `list.txt`, `run.txt`, `skipped.tsv` and `report.json`, and is kept for at least 7 days. The schedule and the credentials and budget for the live cases come from the user (U1 and U5).

How the run gets `release` mode (ruling 248): the gate reads the machine settings `tests/test_suite/test-env.toml`, sets `mode = "release"` and writes the result owner-only to `test-env.run.toml` in the profile directory it builds the suite into (`<target>/release/`, the target directory `cargo llvm-cov show-env` names). The suite executables of that profile read that file first; the machine file is not changed, runs of other profiles (`release-fast`) never see it, and the gate removes it when the run ends, also on failure. A machine file that does not parse stops the stage before the suite runs. Nothing else may build into `<target>/release/` while the gate runs (it would also overwrite the instrumented binaries). The run file holds the credentials of the machine file and is not copied into the artifact directory.

Freshness of evidence at cut-over is 72 hours for ordinary live cases and 7 days for the asynchronous families with a 24 hour window (batch, fine-tune, video). A family that needs 24 hours can only run weekly, so how the 7 day tier is scheduled is an open decision for the design owner (plan decision D12). It is written back into design section 11 when decided.

## record

Not a gate. It produces replay samples.

```
cargo test --release --test test_suite
```

with `mode = "record"` (and the `[live]` settings of the batch) in `tests/test_suite/test-env.toml`; set it back to `local` after the batch.

`record` is as strict as `release` about missing dependencies. The difference is what the live cases do. In `release` mode the replay upstream serves the stored exchanges. In `record` mode the live cases call the real provider and the gateway keeps every outbound request and the raw upstream response. One batch is one provider on one dedicated credential in one closed window (adr_010 section 3). The output is imported with `xtask replay-import`, scanned with `xtask replay-scan`, and reviewed by someone other than the recorder before it counts.

## pre-commit

Cheap checks that run on the staged tree.

```
xtask zero-python --staged
xtask strict-scan
```

The first rejects any Python file, interpreter reference or Python packaging in the staged files. The second rejects `#[ignore]`, environment reads outside the allowlist (by file and call; no setting is read from the environment, ruling 248) and live cases that never reach a live call, so a skip cannot pass as success.
