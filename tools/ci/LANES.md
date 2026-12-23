# CI lanes: result contract and scheduled coverage

This file serves two readers:
- the owner of `ci.yml` and `classify.py`;
- whoever owns the repository settings that decide where scheduled jobs run.

The maintenance workflows follow it: `governance`, `os-fixtures`, `test-matrix` and `os-deps`.

## What the merge gate sees

`ci-summary` is the check `main` requires. It judges a lane only if `ci.yml` calls it, so every lane in `classify.py` is `called`: build, qemu, test-matrix, fixtures, deps, unsafe, fuzz, image, kernel and repro. Until this was so, `os-kernel` could still be running, or have failed, while the gate was green (pull request 159 merged that way).

| Not judged by `ci-summary` | Why | Who decides |
|---|---|---|
| `registry` and `dco` (`governance.yml`) | `registry` also runs on issue events; `dco` only reports until `DCO_ENFORCE` is set | the maintainer may require them in the ruleset |
| `unsafe-review` | It must run from the base branch (`pull_request_target`), which a called lane cannot | the maintainer may require it in the ruleset |

Scheduled and manual runs of a lane still start from its own workflow file.

`--check-contract` also refuses what would let a lane pass without running: a conditional job in a called workflow (GitHub reports the call as a success when a job was skipped; `MAY_SKIP` names the one exception) and `continue-on-error`. A pull request can edit these files and this check with them, so a change under `.github/` or to `classify.py` needs a human look.

## Lane result contract

`ci.yml` calls a lane with `uses: ./.github/workflows/<lane>.yml` and today reads only `needs.<lane>.result`: success, failure, cancelled or skipped. That can't tell "passed with evidence" from "passed with nothing to check". So each lane also returns a `result` string:

| Lane workflow | `outputs.result` | Job succeeds when | Meaning of each value |
|---|---|---|---|
| `test-matrix.yml` | `ok`, `zero-evidence`, `absent-artifact`, `invalid`, `stale` | `ok` or `zero-evidence` | See "test-matrix results" below |
| `os-fixtures.yml` | `ok`, `failed` | `ok` | `failed` covers `verify`, the byte comparison with upstream, and the negative cases (exit code in the log) |

**Inputs:** none. A called workflow sees the caller's `github.event_name`, so a lane tells a pull request from a push without an input. A future input must have a default, so an older `ci.yml` keeps working.

**Rules for `ci-summary`** (S02 owns the change):
1. A selected lane passes only if `needs.<lane>.result == 'success'` **and** `needs.<lane>.outputs.result` is one of the lane's passing values. A success with an empty or unknown `result` is a contract breach and fails.
2. Show `result` in the table. `zero-evidence` must read as "passed: zero evidence records", never just "passed".
3. A skipped lane has no `result`. It is reported as today.

Example (to go into `ci.yml` by its owner):

```yaml
  test-matrix:
    needs: classify
    if: needs.classify.outputs.test-matrix == 'true'
    uses: ./.github/workflows/test-matrix.yml
  # ci-summary: NEEDS carries needs.test-matrix.outputs.result
```

### test-matrix results

`tools/ci/test-matrix.sh OUT` writes `OUT/result.json`:

```json
{"lane": "test-matrix", "result": "zero-evidence", "records": 0, "kernel_records": 0, "filled_cells": 0, "rows": 14,
 "cells": {"pass": 0, "fail": 0, "pending": 66, "n/a": 4}, "min_records": 0}
```

| result | When | Exit |
|---|---|---|
| `ok` | at least one cell is filled by a kernel record; the committed matrix is current | 0 |
| `zero-evidence` | no cell is filled: no kernel record, only test-stub records, or kernel records no row matches; the matrix is current, all cells `pending` or `n/a` | 0, or 1 when `TEST_MATRIX_MIN_RECORDS` is above the count |
| `absent-artifact` | a record names a serial log that does not exist, and nothing else is wrong | 3 |
| `invalid` | schema validation fails, or a record or the definition breaks a rule (including a log that exists but does not match its size or SHA-256) | 1 |
| `stale` | `docs/hardware/test-matrix.md` differs from what the records generate | 1 |

On main today (51ea5ef) the result is `zero-evidence`: 0 records, 14 rows, 66 pending cells and 4 n/a.

## Maintenance scripts: exit codes

| Script | 0 | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|---|
| `governance.sh` | ok (upstream `checked`, `unavailable` or `not-requested`) | registry `invalid` | `unreadable` input: an export that is an API error body, empty or not JSON | upstream `unavailable` while `GOVERNANCE_REQUIRE_UPSTREAM=1` | | |
| `dco.py` | all signed, or report mode | enforce mode and a sign-off is missing | git error (in both modes) | | | |
| `os-fixtures.sh` | ok | a check or a negative case failed | | | | |
| `compare_baseline.py` | same meaning | changed | unparsable | | | |
| `test-matrix.sh` | `ok` or `zero-evidence` | `invalid`, `stale`, or below the minimum record count | | `absent-artifact` | | |
| `os-deps.sh` (KOS-009 tree) | ok | a check or a negative case failed | ledger version not `x.y.z` | | cargo-deny is not the exact version (`DEPS_NO_INSTALL=1`, or still wrong after installing) | advisory database older than `DEPS_MAX_DB_AGE_DAYS`, or missing |

## Scheduled coverage

GitHub runs `schedule:` triggers **only from the default branch**. The default branch is `claude/determined-maxwell-bwfjee` at `fee2d33`, and it holds only `os-build.yml` and `os-qemu.yml`. None of the weekly jobs below has a definition there, so **none of them has ever run on a schedule**.

| Workflow | Cron (UTC) | Where it is defined | What the scheduled run does differently from a pull request |
|---|---|---|---|
| `governance` | `17 5 * * 1` (Mon) | main (51ea5ef) | Requires the FZKML/fzkml export: if upstream is unavailable it exits 3; a pull request only warns. DCO does not run (it is per-PR) |
| `os-fixtures` | `29 5 * * 3` (Wed) | this change | Also re-runs the hosted baseline and compares its meaning (`compare_baseline.py`). Pull requests run only the offline byte checks through `ci.yml` |
| `os-deps` (RustSec) | `17 4 * * 1` (Mon) | KOS-009 tree only (main before the #148 restoration; branch `claude/kos-008-unsafe-policy-17966799688274`) | Fails if the fetched advisory database is more than 14 days old. Never restores a pull request's cache |
| `os-fuzz` | `41 3 * * 2` (Tue) | #125 only | 900 s per target instead of 120 s |

Cron and pull-request behaviour stay separate in these ways:
- the scheduled job runs from the default branch's own workflow file;
- `github.event_name == 'schedule'` selects the stricter behaviour above;
- concurrency groups include the ref, and governance also includes the event, so a weekly run never cancels a pull request run or is cancelled by one;
- scheduled runs save caches; pull requests only restore them (os-deps, once the cache is admitted).

### Owner's plan for the intended default branch (no setting changed here)

1. Land #148, so main's tree is 51ea5ef again.
2. Land this change on main. The new KOS-008/009 pull request then brings `os-deps.yml` back with its changes. #125 brings `os-fuzz.yml`.
3. **Owner action (settings):** make `main` the default branch. Until then, every row above stays unscheduled.
4. Verify, with read-only calls:
   - `gh api repos/FZKML/fzkml-os --jq .default_branch` returns `main`.
   - `gh api repos/FZKML/fzkml-os/actions/workflows --jq '.workflows[]|[.name,.path,.state]'` lists governance, os-fixtures, os-deps and os-fuzz as `active`.
   - Run each once with `workflow_dispatch` on main and check that its summary shows the schedule-only lines. Governance: the upstream row reads `checked`. os-fixtures: the hosted-baseline comparison reads "same meaning". os-deps: the advisory database line shows a date.
   - After the first cron times above, `gh api 'repos/FZKML/fzkml-os/actions/runs?event=schedule&per_page=20' --jq '.workflow_runs[]|[.name,.head_branch,.conclusion,.html_url]'` shows one run per workflow on `main`.
   - GitHub disables scheduled workflows after 60 days with no repository activity. Re-check `state` after a quiet period.
5. No branch protection, secret or variable is needed for any of this. `DCO_ENFORCE` stays an owner decision, as CONTRIBUTING.md says.

## Credentials, pins and artifacts (unchanged)

- Every job keeps `permissions: contents: read`. The governance `registry` job adds `issues: read`.
- Checkout keeps `persist-credentials: false`.
- Actions stay pinned to full commit SHAs that are in the ledger. This change adds no new action.
- Artifacts keep the `untrusted-` prefix and 14-day retention. The new one is `untrusted-hosted-baseline`.
