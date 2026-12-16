# Capture of the real tool outputs

The tests below read output files that only a real run can produce. They are captured once, at
the checkpoint where the test suite is built, and committed here together with `SOURCE.md`.
Until then the tests that read them fail with a message naming this file.

| Fixture | Read by | Capture command (from the repository root) |
|---|---|---|
| `libtest_list.txt` | `xtask::parity::results_parsing::the_captured_list_output_names_every_harness_test` | `cargo test --release --test test_suite harness:: -- --skip api_http::harness:: --skip sandbox_runner::harness:: --list > tests/test_suite/fixtures/xtask/libtest_list.txt` |
| `libtest_run.txt` | `xtask::parity::results_parsing::the_captured_run_output_accounts_for_the_listed_tests` | `cargo test --release --test test_suite harness:: -- --skip api_http::harness:: --skip sandbox_runner::harness:: > tests/test_suite/fixtures/xtask/libtest_run.txt` |
| `llvm_cov_summary.json` | `xtask::coverage_gate::the_captured_llvm_cov_summary_is_readable_and_names_the_gated_paths` | the `cargo llvm-cov` commands and the `llvm-cov export` under "The coverage export" below (run from `target/llvm-cov-target/cfg` with `--manifest-path`), then the reduction below into `tests/test_suite/fixtures/xtask/llvm_cov_summary.json` |

### The coverage export

`llvm_cov_summary.json` keeps the name the release gate gives its coverage output
(`release::coverage_stage` writes `<out>/llvm_cov_summary.json`), but since ruling 218 it is the
full JSON export, not `--summary-only`: the gate checks coverage exceptions line by line against
each file's `segments`, so a summary-only capture fails the exception check. The profiles are
merged by the command `release::coverage_merge_command` runs (`llvm-cov report --release --json -v`),
and the export itself is `llvm-cov export` run with the same objects and filters and the test
binary named first (see "The order of the objects" below), as `release::coverage_report_command`
builds it from the invocation the merge logs.

The coverage build uses release-profile overrides (rulings 205c, 205e, 205f) that `Cargo.toml`
does not carry: the default release profile (fat LTO, `codegen-units = 1`) does not fit the 18 GB
build host under coverage instrumentation. `cargo --config K=V llvm-cov ...` does not apply them:
cargo does not forward `--config` to the external `cargo-llvm-cov` subcommand (cargo-llvm-cov
0.8.2 has no `--config` option of its own), so the build silently keeps the default release
profile. The overrides are read instead from a cargo config file in the working directory of the
commands, `target/llvm-cov-target/cfg/.cargo/config.toml`, and the commands name the workspace
with `--manifest-path` (the repository's own `.cargo/config.toml` is still read as an ancestor):

```toml
[profile.release]
lto = "off"
codegen-units = 256

[profile.release.package.litellm-test-suite]
opt-level = 1

[build]
jobs = 1
```

Line coverage does not depend on LTO or codegen units; the test crate (`litellm-test-suite`) is
not a gated path, so its lower `opt-level` leaves the gated crates' coverage unchanged; `jobs = 1`
bounds concurrent codegen memory. `Cargo.toml` and the release profile stay unchanged.

Every crate is instrumented (ruling 205f), the test crate `test_suite` included, so every
product function the suite executes is counted, also where its code is compiled into the test
crate: async fn bodies and generic functions are monomorphized in the calling crate, and small
non-generic functions may be inlined there. (The earlier rustc wrapper of rulings 205d/205e, which
compiled the test crate without `-C instrument-coverage`, was abandoned because it left every
such body uncounted: async bodies driven directly from the tests read 0.)

Child processes: the suite starts `litellm-server`, `sandbox-runner` and the fixture CLIs with a
cleared environment (`env_clear()`), so they do not see cargo-llvm-cov's `LLVM_PROFILE_FILE`
and write their profiles under the default name `default_<signature>_0_<pid>.profraw` into their
own working directory (`tests/test_suite/` for the server, session directories under
`dist/test_suite/` for the sandbox CLIs). They are moved into `target/llvm-cov-target/` before
the report, which merges every `*.profraw` there. Without this step the server's handling of
the HTTP suites is missing from the report.

With the file in place, from the repository root (stale `*.profraw` cleared
first; no other cargo or rustc running):

```sh
rm -f target/llvm-cov-target/*.profraw target/llvm-cov-target/*.profdata
cd target/llvm-cov-target/cfg
for b in "litellm-server litellm-server" "litellm-infra-documents litellm-pdf-worker" \
         "litellm-sandbox-runner sandbox-runner" "litellm-cli litellm" "xtask xtask"; do
  set -- $b   # the binaries the suite starts, instrumented into target/llvm-cov-target/release
  cargo llvm-cov run --manifest-path ../../../Cargo.toml --no-report --release -p $1 --bin $2 -- --help
done
rm -f ../*.profraw
touch run-start
# PostgreSQL and Redis come from tests/test_suite/test-env.toml (ruling 248).
cargo llvm-cov --manifest-path ../../../Cargo.toml --no-report --release --test test_suite
cd ../../..
find . -name '*.profraw' -not -path './target/*' -newer target/llvm-cov-target/cfg/run-start \
  -print0 | xargs -0 -I{} mv {} target/llvm-cov-target/
LLVM_BIN=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin
cd target/llvm-cov-target/cfg
cargo llvm-cov report --manifest-path ../../../Cargo.toml --release --json -v 2> ../report-v.log > /dev/null
OBJECTS=$(grep -o -- '-object [^ ]*' ../report-v.log | awk '{print $2}')
TEST_BIN=$(printf '%s\n' $OBJECTS | grep '/deps/test_suite-')
REST=$(printf '%s\n' $OBJECTS | grep -v '/deps/test_suite-')
IGNORE=$(grep -o -- "-ignore-filename-regex '[^']*'" ../report-v.log | sed "s/^-ignore-filename-regex '//; s/'$//")
PROFDATA=$(grep -oE -- "-instr-profile[= ][^ ]+" ../report-v.log | head -n 1 | sed -E "s/^-instr-profile[= ]//; s/'//g")
test -f "$PROFDATA" || { echo "report-v.log names no merged profile data" >&2; exit 1; }
"$LLVM_BIN/llvm-cov" export -instr-profile="$PROFDATA" -object "$TEST_BIN" $(printf -- '-object %s ' $REST) \
  -ignore-filename-regex "$IGNORE" > ../../../dist/llvm_cov_export.json
cd ../../..
```

The merged profile data is the one the logged `llvm-cov export` reads (`-instr-profile`), not
a fixed name: `cargo llvm-cov` chooses the file name of the merged profile itself, so the export
reads the path from `report-v.log` and stops when the log names none, instead of assuming
`litellm.profdata`. `release::coverage_report_command` keeps that option from the same log.

### The order of the objects

`cargo llvm-cov report` hands `llvm-cov` its objects sorted by path, so the auxiliary binaries of
the test package (`release/bench_*`, `billing_probe`, `drill_probe`, `fake_harness_cli`,
`stdio_mcp_fixture`) come before `release/deps/test_suite-*`. `llvm-cov` keeps only the first
record of a function name it loads for a set of files and drops the later ones. Small non-generic
functions are cross-crate inlinable: they are compiled as local copies where they are called (the
test binary holds ten local copies of `managed_resource::transition`), and the crate that defines
them carries a record whose regions all count zero. An auxiliary binary links that zero record
without any live copy; loaded first, it hides the test binary's record of the same name and hash,
so functions the suite runs read 0. Evidence (2026-12-10 capture, same `litellm.profdata`):
`llvm-profdata show` holds `ResourceEvent::name` with count 95 and `transition` with count 676;
`llvm-cov report` over `crates/domain/src/state/managed_resource.rs` gives 100% lines with the
test binary alone or named first, 36.59% with `bench_hot_account` named first, and 0 for both
functions in the export `cargo llvm-cov report` writes. Naming the test binary first changes no
file for the worse and leaves the result unchanged under any order of the product binaries. The
release gate does the same: `release::coverage_report_command` takes the `llvm-cov export`
invocation `cargo llvm-cov report -v` logs and names `deps/test_suite-*` first (ruling 238).

Run all `cargo llvm-cov` commands from the same directory so the report reads the profiles of
the build it instrumented. The test run's own result does not gate the capture: under coverage
two `sandbox_runner` tests that assert the child environment see the profiler runtime's
`__LLVM_PROFILE_RT_INIT_ONCE` variable, and `xtask::coverage_gate` fails until this fixture
exists. `xtask::replay::replay_scan_binary_exits_nonzero_on_a_hit_without_echoing_it` runs the
prebuilt `xtask` from the target directory, hence `xtask` in the binary loop (missing from the
2026-12-10 capture, where that test failed on `target/llvm-cov-target/release/xtask`).
Captured 2026-12-16 at `2100257510e` (ruling 205f, test binary first): the instrumented product
binaries of the loop above took 65 min, the test build 63m32s (memory free never under 33%, swap
peak 20.4 GB, disk 87-89%), the run 15870 passed / 2 failed (the two `sandbox_runner` tests
above) in 1456 s; 1545 profiles merged (22 under cargo-llvm-cov's name, 1523 server, runner and
sandbox CLI profiles from `tests/test_suite/` and `dist/test_suite/`).

Size: the full export carries per-file `segments`, `branches` and `expansions` and a
`functions` array with every function's regions, so for this workspace it is expected to run to
hundreds of megabytes, beyond what the repository takes (GitHub refuses files over 100 MB). The
gate reads only `data[0].files[].filename` and `.segments`: since ruling 238 each file's line
coverage is counted from its merged segments (llvm `LineCoverageStats`), the same per-line data
the exceptions are checked against, and `.summary.lines` (aggregated per function by llvm-cov) is
no longer read; the reduction still keeps it. The committed fixture is the export reduced to those
keys by one mechanical `jq` step, never by hand:

```sh
jq -c '{type, version, data: [{files: [.data[0].files[] | {filename, segments, summary: {lines: .summary.lines}}], totals: .data[0].totals}]}' \
  dist/llvm_cov_export.json > tests/test_suite/fixtures/xtask/llvm_cov_summary.json
```

Expected size of the reduced file: tens of megabytes (one segment array per instrumented file).
`SOURCE.md` records the byte sizes of both the raw export and the reduced fixture next to the
commands; if the reduced file still exceeds 50 MB, stop and report it rather than splitting or
trimming it further.

`SOURCE.md` records, for each file, the command above, the date and the output of
`git rev-parse HEAD`. A fixture is never edited by hand and never replaced by constructed text.
