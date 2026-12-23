#!/usr/bin/env bash
# KOS-014: the governance checks. Run by .github/workflows/governance.yml and
# runnable locally from the repository root.
#
#   tools/ci/governance.sh [ISSUES_EXPORT [UPSTREAM_EXPORT]]
#
# Without exports, checks the registry file and its negative cases. With an
# export of this repository's issues (gh api
# 'repos/FZKML/fzkml-os/issues?state=all&per_page=100' --paginate --slurp),
# also checks the registry against GitHub; with an export of FZKML/fzkml's
# issues, also checks that upstream uses no KOS ID.
#
# Also checks governance/gates.toml (tools/governance/gates.py), with the
# issues export against the prerequisites the gate issues list.
#
# Three outcomes are kept apart, in the output, the step summary and
# GOVERNANCE_RESULT (JSON, optional):
# - registry `ok`, `invalid` (a rule is broken: exit 1) or `unreadable`
#   (a file or export cannot be read, or is an API error body: exit 2);
# - upstream `checked`, `unavailable` (UPSTREAM_STATUS says why the export
#   could not be made) or `not-requested`. Unavailable is a warning, unless
#   GOVERNANCE_REQUIRE_UPSTREAM=1 (the weekly run): then exit 3;
# - DCO: tools/governance/dco.py's report/enforce cases always run here
#   (tools/ci/dco-negative.sh); the per-PR sign-off check is the workflow's
#   `dco` job, report-only until DCO_ENFORCE is "true".
set -euo pipefail

issues="${1:-}"
upstream="${2:-}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
result_file="${GOVERNANCE_RESULT:-}"
require_upstream="${GOVERNANCE_REQUIRE_UPSTREAM:-0}"
args=()
[[ -n "$issues" ]] && args+=(--issues "$issues")
[[ -n "$upstream" ]] && args+=(--upstream "$upstream")

if [[ -n "$upstream" ]]; then
  upstream_state="checked"
  upstream_note="FZKML/fzkml issue export compared"
elif [[ -n "${UPSTREAM_STATUS:-}" ]]; then
  upstream_state="unavailable"
  upstream_note="$UPSTREAM_STATUS"
else
  upstream_state="not-requested"
  upstream_note="no upstream export given"
fi

printf '\n== KOS registry\n'
set +e
result="$(python3 -I tools/governance/kos_registry.py check "${args[@]}" 2>&1)"
status=$?
set -e
echo "$result"
case $status in
  0) registry_state="ok" ;;
  1) registry_state="invalid" ;;
  *) registry_state="unreadable" ;;
esac

printf '\n== upstream: %s (%s)\n' "$upstream_state" "$upstream_note"
if [[ "$upstream_state" == unavailable ]]; then
  echo "::warning::upstream FZKML/fzkml unavailable: $upstream_note; the upstream KOS-ID check did not run"
fi

write_result() {
  [[ -n "$result_file" ]] || return 0
  python3 -I - "$result_file" "$registry_state" "$status" "$upstream_state" "$upstream_note" "$1" <<'PY'
import json, sys
path, registry, code, upstream, note, overall = sys.argv[1:]
json.dump({"lane": "governance", "result": overall, "registry": registry, "registry_exit": int(code),
           "upstream": upstream, "upstream_note": note}, open(path, "w"), indent=2)
PY
}

{
  echo "## Governance"
  echo
  echo "| Check | Result |"
  echo "|---|---|"
  echo "| KOS registry | \`$registry_state\` (exit $status) |"
  echo "| Upstream (FZKML/fzkml) | \`$upstream_state\`: $upstream_note |"
  echo
  echo '```'
  echo "$result"
  echo '```'
} >> "$summary"

if [[ $status -ne 0 ]]; then
  write_result "$registry_state"
  echo "governance result: registry $registry_state (exit $status)"
  exit "$status"
fi

printf '\n== gate checklists (governance/gates.toml)\n'
python3 -I tools/governance/gates.py check ${issues:+--issues "$issues"}
python3 -I -m unittest discover -s tools/governance -p 'test_*.py'

printf '\n== negative cases\n'
tools/ci/governance-negative.sh "$issues"

printf '\n== DCO report/enforce cases\n'
tools/ci/dco-negative.sh

if [[ "$upstream_state" == unavailable && "$require_upstream" == 1 ]]; then
  write_result "upstream-unavailable"
  echo "governance result: upstream unavailable and required (GOVERNANCE_REQUIRE_UPSTREAM=1)"
  echo "| Required upstream | **missing**: this run needs the upstream check |" >> "$summary"
  exit 3
fi
write_result "ok"
echo "governance result: ok (registry ok; upstream $upstream_state)"
