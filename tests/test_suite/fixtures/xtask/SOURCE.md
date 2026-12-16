# Source of the captured fixtures

The harness tests are the top-level `harness::` module of the suite; the two `--skip` filters
leave out the `harness::` modules of `api_http` and `sandbox_runner`, which the substring filter
`harness::` also matches.

| File | Command (repository root, `release-fast` profile) | Date | `git rev-parse HEAD` |
|---|---|---|---|
| `libtest_list.txt` | `cargo test --profile release-fast --test test_suite harness:: -- --skip api_http::harness:: --skip sandbox_runner::harness:: --list` | 2026-12-03 | 25e8cc458073b6ddb64426747c28a002e87862dd |
| `libtest_run.txt` | `cargo test --profile release-fast --test test_suite harness:: -- --skip api_http::harness:: --skip sandbox_runner::harness::` | 2026-12-03 | 25e8cc458073b6ddb64426747c28a002e87862dd |
| `llvm_cov_summary.json` | the `cargo llvm-cov` capture of CAPTURE.md "The coverage export" (`release` profile with the `target/llvm-cov-target/cfg` overrides, every crate instrumented including the test crate, ruling 205f; `llvm-cov export` with the test binary first), then its `jq` reduction; raw export `dist/llvm_cov_export.json` 239160085 bytes, reduced fixture 32842751 bytes | 2026-12-16 | 2100257510e892c238b57a4efa86a25fcf130335 |
