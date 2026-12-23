#!/usr/bin/env bash
# KOS-014: prove what tools/governance/dco.py reports and enforces, in a
# throwaway repository with synthetic identities (example.invalid). Report
# mode must exit 0 and still name every missing sign-off; enforce mode must
# exit 1 on the same commits; a git error must exit 2 in both modes. Offline.
#
#   tools/ci/dco-negative.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
dco=(python3 -I "$root/tools/governance/dco.py")
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
pass=0
fail=0

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
g() { git -C "$work/repo" "$@"; }
git init -q -b trunk "$work/repo"
g config user.name "Alice Example"
g config user.email "alice@example.invalid"
g config commit.gpgsign false
commit() {  # commit FILE CONTENT MESSAGE
  printf '%s\n' "$2" > "$work/repo/$1"
  g add "$1"
  g commit -q -m "$3"
}

commit base.txt base "base"
base="$(g rev-parse HEAD)"

# check NAME RANGE MODE WANT_EXIT WANT_TEXT
check() {
  local name="$1" range="$2" mode="$3" want="$4" text="$5" code=0
  local args=(${range/../ })
  [[ "$mode" == enforce ]] && args+=(--enforce)
  (cd "$work/repo" && "${dco[@]}" "${args[@]}") > "$work/out.txt" 2>&1 || code=$?
  if [[ "$code" == "$want" ]] && grep -qF -- "$text" "$work/out.txt"; then
    pass=$((pass + 1))
    printf 'ok     %-34s %-7s exit %s\n' "$name" "$mode" "$code"
  else
    fail=$((fail + 1))
    printf 'WRONG  %-34s %-7s exit %s, wanted %s with: %s\n' "$name" "$mode" "$code" "$want" "$text"
    cat "$work/out.txt"
  fi
}

# Signed: passes in both modes.
commit a.txt a "signed

Signed-off-by: Alice Example <ALICE@example.invalid>"
signed="$(g rev-parse HEAD)"
check signed-case-insensitive "$base..$signed" report 0 "0 missing a sign-off; report only"
check signed-case-insensitive "$base..$signed" enforce 0 "0 missing a sign-off; enforced"

# Unsigned author: reported (exit 0) and enforced (exit 1).
commit b.txt b "unsigned"
unsigned="$(g rev-parse HEAD)"
check unsigned-author "$signed..$unsigned" report 0 "1 missing a sign-off; report only (not enforced)"
check unsigned-author "$signed..$unsigned" report 0 '`Alice Example <alice@example.invalid>`'
check unsigned-author "$signed..$unsigned" enforce 1 "1 missing a sign-off; enforced"

# Co-author without a sign-off of their own.
commit c.txt c "co-authored

Co-authored-by: Bob Example <bob@example.invalid>
Signed-off-by: Alice Example <alice@example.invalid>"
coauthor="$(g rev-parse HEAD)"
check unsigned-co-author "$unsigned..$coauthor" report 0 '`Bob Example <bob@example.invalid>`'
check unsigned-co-author "$unsigned..$coauthor" enforce 1 "1 missing a sign-off; enforced"

# A sign-off by someone else does not cover the author.
commit d.txt d "wrong signer

Signed-off-by: Bob Example <bob@example.invalid>"
wrong="$(g rev-parse HEAD)"
check other-signer "$coauthor..$wrong" enforce 1 "1 missing a sign-off; enforced"

# An AI agent's co-author line needs no sign-off, but the author still does.
commit e.txt e "with an agent

Co-authored-by: Claude <noreply@anthropic.com>
Signed-off-by: Alice Example <alice@example.invalid>"
assisted="$(g rev-parse HEAD)"
check agent-co-author "$wrong..$assisted" enforce 0 "0 missing a sign-off; enforced"
commit f.txt f "with an agent, unsigned

Co-authored-by: Claude <noreply@anthropic.com>"
check agent-co-author-unsigned "$assisted..$(g rev-parse HEAD)" enforce 1 '`Alice Example <alice@example.invalid>` |'
# A commit the agent authored is never shown as signed, even by itself; any
# other co-author still has to sign.
agent_base="$(g rev-parse HEAD)"
g config user.name "Claude"
g config user.email "noreply@anthropic.com"
commit h.txt h "by an agent

Signed-off-by: Claude <noreply@anthropic.com>"
by_agent="$(g rev-parse HEAD)"
check agent-author "$agent_base..$by_agent" report 0 "agent-made: certified by the maintainer's merge"
check agent-author "$agent_base..$by_agent" report 0 "1 commit(s) made by an AI agent: whoever merges certifies them"
commit i.txt i "by an agent, with a person

Co-authored-by: Bob Example <bob@example.invalid>"
check agent-author-with-person "$by_agent..$(g rev-parse HEAD)" enforce 1 '`Bob Example <bob@example.invalid>` |'
g config user.name "Alice Example"
g config user.email "alice@example.invalid"

# Clean automatic merge, unsigned: exempt. Conflict-resolved merge: not.
g checkout -q -b side "$signed"
commit side.txt side "side

Signed-off-by: Alice Example <alice@example.invalid>"
g checkout -q -b clean "$signed"
commit main.txt main "main

Signed-off-by: Alice Example <alice@example.invalid>"
main_tip="$(g rev-parse HEAD)"
g merge -q --no-edit -m "Merge side" side
clean="$(g rev-parse HEAD)"
check clean-merge-exempt "$main_tip..$clean" enforce 0 "clean automatic merge (exempt)"

g checkout -q -b conflict-a "$signed"
commit a.txt "a from A" "A

Signed-off-by: Alice Example <alice@example.invalid>"
a_tip="$(g rev-parse HEAD)"
g checkout -q -b conflict-b "$signed"
commit a.txt "a from B" "B

Signed-off-by: Alice Example <alice@example.invalid>"
g checkout -q conflict-a
g merge -q --no-edit side >/dev/null 2>&1 || true
g merge conflict-b >/dev/null 2>&1 || true
printf 'resolved by hand\n' > "$work/repo/a.txt"
g add a.txt
g commit -q -m "Merge B with a resolution"
resolved="$(g rev-parse HEAD)"
if [[ "$(g rev-list --parents -n1 "$resolved" | wc -w)" -ne 3 ]] \
   || g merge-tree --write-tree "$resolved^1" "$resolved^2" >/dev/null 2>&1; then
  echo "WRONG  fixture: the resolved merge is not a conflicted two-parent merge"
  exit 1
fi
check resolved-merge-not-exempt "$a_tip..$resolved" report 0 "missing a sign-off; report only"
check resolved-merge-not-exempt "$a_tip..$resolved" enforce 1 "missing a sign-off; enforced"

# A git error is exit 2 in both modes, never a pass.
check bad-revision "$base..0000000000000000000000000000000000000000" report 2 "error: git"
check bad-revision "$base..0000000000000000000000000000000000000000" enforce 2 "error: git"

echo "DCO cases: $pass as expected, $fail not"
echo "- DCO report/enforce cases: $pass as expected, $fail not (\`tools/ci/dco-negative.sh\`)" >> "$summary"
[[ $fail -eq 0 ]]
