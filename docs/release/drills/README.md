# Drill records

One TOML file per drill session, named `<yyyy-mm-dd>.toml` after its `date`, committed next to the evidence it names. The runbook is `docs/release/dr-drills.md`.

Top-level fields: `source_tip` (the last commit that changed a source path, decision D10), `environment` (the disposable environment the drills ran in) and `date` (a quoted `"yyyy-mm-dd"` string). Each drill is one `[[drills]]` table with `case` (the full test id, `e2e::drills::...`), `artifact` (a committed strict-run directory of the repository, relative path, no `..`, holding the `list.txt`, `run.txt` and `report.json` of the run) and `sha256` (the sha256 of that `run.txt`). Unknown keys are refused (ruling 218).

`xtask release-gate` reads every record. A record whose `source_tip` is no longer valid for `HEAD` covers nothing (it is counted as stale). A case of a valid record is covered only when its run directory shows the case `ok` and the `source_tip` of the run's `report.json` is also valid for `HEAD`. The cases listed in `docs/parity/required_drills.toml` must each be covered by a valid record. Missing coverage blocks the cut-over profile and is only reported in the rc profile. A malformed record, one whose artifact is not a run directory or whose `run.txt` digest differs, and one whose run does not show its case passed, fail in both profiles.

This directory holds no record yet. The first one is written when the drills run in a disposable environment.
