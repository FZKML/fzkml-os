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
set -euo pipefail

issues="${1:-}"
upstream="${2:-}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
args=()
[[ -n "$issues" ]] && args+=(--issues "$issues")
[[ -n "$upstream" ]] && args+=(--upstream "$upstream")

printf '\n== KOS registry\n'
set +e
result="$(python3 -I tools/governance/kos_registry.py check "${args[@]}")"
status=$?
set -e
echo "$result"
{
  echo "## KOS registry"
  echo
  echo '```'
  echo "$result"
  echo '```'
} >> "$summary"
[[ $status -eq 0 ]] || exit "$status"

printf '\n== negative cases\n'
tools/ci/governance-negative.sh "$issues"
