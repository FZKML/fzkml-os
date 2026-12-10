#!/usr/bin/env bash
# KOS-014: show that the KOS registry check rejects each violation it claims
# to catch. Each case edits a copy of the registry (or of an issue export)
# and must make `kos_registry.py check` exit 1.
#
#   tools/ci/governance-negative.sh [ISSUES_EXPORT]
#
# Registry-only cases always run. With ISSUES_EXPORT (an export of this
# repository's issues), the cases that compare with GitHub run as well.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
tool=(python3 -I "$root/tools/governance/kos_registry.py")
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
pass=0
fail=0

# case_ NAME EXPECTED PYTHON [EXTRA CHECK ARGS...]: PYTHON edits `r` (the
# registry) and, when exports are given, `issues` (a list of pages) and
# `upstream`. The check must exit 1 with an error line containing EXPECTED.
case_() {
  local name="$1" expected="$2" edit="$3"; shift 3
  python3 -I - "$root/governance/kos-registry.json" "$work/registry.json" \
    "${issues:-}" "$work/issues.json" "$work/upstream.json" "$edit" <<'PY'
import json, sys
src, dst, issues_src, issues_dst, upstream_dst, edit = sys.argv[1:]
r = json.load(open(src))
issues = json.load(open(issues_src)) if issues_src else []
upstream = [{"number": 1, "title": "[OS-01] upstream plan item"}]
exec(edit)
json.dump(r, open(dst, "w"))
json.dump(issues, open(issues_dst, "w"))
json.dump(upstream, open(upstream_dst, "w"))
PY
  set +e
  "${tool[@]}" check --registry "$work/registry.json" "$@" > "$work/out.txt" 2>&1
  local status=$?
  set -e
  if [[ $status -eq 1 ]] && grep -q "^error: .*$expected" "$work/out.txt"; then
    pass=$((pass + 1))
    printf 'rejected  %-40s %s\n' "$name" "$(grep -m1 '^error' "$work/out.txt")"
  else
    fail=$((fail + 1))
    printf 'WRONG     %-40s exit %s, expected an error containing: %s\n' "$name" "$status" "$expected"
    cat "$work/out.txt"
  fi
}

issues="${1:-}"
echo "== registry"
case_ short-id 'does not match' 'r["entries"][14]["id"] = "KOS-14"'
case_ duplicate-id 'registered twice' 'r["entries"][15]["id"] = r["entries"][14]["id"]; r["entries"].sort(key=lambda e: e["id"])'
case_ duplicate-issue 'carries two IDs' 'r["entries"][15]["issue"] = r["entries"][14]["issue"]'
case_ non-positive-issue 'not a positive integer' 'r["entries"][0]["issue"] = 0'
case_ unsorted 'sorted by id' 'r["entries"][0], r["entries"][1] = r["entries"][1], r["entries"][0]'
case_ extra-entry-key 'exactly the keys id and issue' 'r["entries"][0]["title"] = "x"'
case_ extra-top-key 'top-level keys' 'r["owner"] = "x"'
case_ retired-reused 'must not be reused' 'r["retired"].append({"id": r["entries"][3]["id"], "issue": 9999, "reason": "test"})'
case_ retired-twice 'retired twice' 'r["retired"] += [{"id": "KOS-998", "issue": 1, "reason": "a"}, {"id": "KOS-998", "issue": 2, "reason": "b"}]'
case_ prefix-is-upstream 'upstream'\''s prefixes' 'r["upstream"]["reserved_prefixes"].append("KOS")'
case_ reserved-id-registered 'collides with an upstream ID' 'r["upstream"]["reserved_ids"].append(r["entries"][5]["id"])'
case_ wrong-pattern 'id_pattern' 'r["id_pattern"] = "^KOS-[0-9]+$"'

if [[ -n "$issues" ]]; then
  echo "== against the issue export"
  case_ entry-points-at-other-issue 'is titled' 'r["entries"][14]["issue"], r["entries"][15]["issue"] = r["entries"][15]["issue"], r["entries"][14]["issue"]' \
    --issues "$work/issues.json"
  case_ entry-without-issue 'not in the export' 'r["entries"].append({"id": "KOS-999", "issue": 99999})' \
    --issues "$work/issues.json"
  case_ unregistered-issue 'not registered' 'issues = issues + [[{"number": 99999, "title": "KOS-999: new"}]]' \
    --issues "$work/issues.json"
  case_ id-reused-by-new-issue 'reuses KOS-014' 'issues = issues + [[{"number": 99999, "title": "KOS-014: again"}]]' \
    --issues "$work/issues.json"
  case_ retired-id-on-issue 'reuses retired ID' 'r["retired"].append({"id": "KOS-999", "issue": 99998, "reason": "t"}); issues = issues + [[{"number": 99999, "title": "KOS-999: back"}]]' \
    --issues "$work/issues.json"
  case_ upstream-uses-kos-id 'uses a KOS ID' 'upstream.append({"number": 2, "title": "Port KOS-101 upstream"})' \
    --issues "$work/issues.json" --upstream "$work/upstream.json"
fi

# Unreadable exports must exit 2 (unreadable), never 0 or 1: a failed download
# is not a clean result and not a registry violation.
unreadable() {
  local name="$1" body="$2" flag="$3" status
  printf '%s' "$body" > "$work/bad-export.json"
  set +e
  "${tool[@]}" check "$flag" "$work/bad-export.json" > "$work/out.txt" 2>&1
  status=$?
  set -e
  if [[ $status -eq 2 ]]; then
    pass=$((pass + 1))
    printf 'unreadable %-37s %s\n' "$name" "$(head -1 "$work/out.txt")"
  else
    fail=$((fail + 1))
    printf 'WRONG     %-40s exit %s, expected 2 (unreadable)\n' "$name" "$status"
    cat "$work/out.txt"
  fi
}
echo "== unreadable exports"
unreadable issues-api-error '{"message": "Not Found", "status": "404"}' --issues
unreadable issues-empty '[]' --issues
unreadable issues-not-json 'Bad Gateway' --issues
unreadable issues-error-page '[{"message": "API rate limit exceeded"}]' --issues
unreadable upstream-api-error '{"message": "Resource not accessible by integration"}' --upstream
unreadable upstream-empty '[[]]' --upstream
unreadable upstream-not-issues '[{"name": "x"}]' --upstream

echo "KOS registry negative cases: $pass rejected as expected, $fail not"
[[ $fail -eq 0 ]]
