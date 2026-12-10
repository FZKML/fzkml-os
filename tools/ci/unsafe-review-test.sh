#!/usr/bin/env bash
# KOS-008: offline tests for the unsafe-review gate. No network: git
# histories are built in a temporary directory, and a fake `gh` on PATH
# serves PR metadata and review pages from files. Run by
# .github/workflows/os-unsafe.yml and runnable locally from the repository
# root.
set -euo pipefail

root="$(pwd)"
gate="$root/tools/ci/unsafe-review-gate.sh"
decide="$root/tools/ci/unsafe-review-decide.jq"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
failed=0
results=()

pass() { results+=("| $1 | ok |"); echo "ok: $1"; }
bad() { results+=("| $1 | **FAILED** |"); echo "FAILED: $1" >&2; failed=1; }

# ---- the workflow: read-only, re-evaluated on every relevant event -------

wf="$root/.github/workflows/unsafe-review.yml"
wf_check() { # wf_check NAME PYTHON_EXPRESSION_ON_w
  if python3 -I - "$wf" "$2" <<'PY'; then pass "workflow: $1"; else bad "workflow: $1"; fi
import re, sys
text = open(sys.argv[1]).read()
w = {"text": text}
# The few keys checked are simple enough to read without a YAML parser.
m = re.search(r"(?m)^permissions:\n((?:  .*\n)+)", text)
w["permissions"] = dict(re.findall(r"^  ([\w-]+): (\w+)", m.group(1), re.M)) if m else None
w["pr_types"] = re.search(r"(?ms)^  pull_request:\n    types: \[([^\]]*)\]", text)
w["review_types"] = re.search(r"(?ms)^  pull_request_review:\n    types: \[([^\]]*)\]", text)
split = lambda m: {t.strip() for t in m.group(1).split(",")} if m else set()
w["pr_types"], w["review_types"] = split(w["pr_types"]), split(w["review_types"])
sys.exit(0 if eval(sys.argv[2], {}, {"w": w}) else 1)
PY
}
wf_check "token is read-only (contents, pull-requests)" \
  'w["permissions"] == {"contents": "read", "pull-requests": "read"}'
wf_check "never pull_request_target (no privileged token on PR code)" \
  '"pull_request_target" not in w["text"]'
wf_check "re-runs on new commits, labels and edits" \
  '{"opened","synchronize","reopened","labeled","unlabeled","edited"} <= w["pr_types"]'
wf_check "re-runs when a review is submitted, edited or dismissed" \
  '{"submitted","edited","dismissed"} <= w["review_types"]'
# shellcheck disable=SC2016 # a literal GitHub expression, not shell
wf_check "a newer event cancels an older run for the same PR" \
  '"group: unsafe-review-${{ github.event.pull_request.number }}" in w["text"] and "cancel-in-progress: true" in w["text"]'
wf_check "checkout does not keep the token" '"persist-credentials: false" in w["text"]'
wf_check "the gate comes from the base commit" '"BASE_SHA" in w["text"] and "RUNNER_TEMP/gate" in w["text"]'

# ---- decision rules (pure) ----------------------------------------------

HEAD=1111111111111111111111111111111111111111
OLD=2222222222222222222222222222222222222222

# review LOGIN STATE COMMIT TIME [ASSOCIATION] [TYPE] [ID]
review() {
  jq -n -c --arg l "$1" --arg s "$2" --arg c "$3" --arg t "$4" \
    --arg a "${5:-COLLABORATOR}" --arg ty "${6:-User}" --argjson id "${7:-1}" \
    '{user: {login: $l, type: $ty}, state: $s, commit_id: $c,
      submitted_at: $t, author_association: $a, id: $id}'
}

# decision NAME WANT_OK WANT_APPROVERS LABELS REQUIRED REVIEWERS REVIEW...
decision() {
  local name="$1" want_ok="$2" want_approvers="$3" labels="$4" required="$5" reviewers="$6"
  shift 6
  local reviews
  reviews="$(printf '%s\n' "$@" | jq -s -c .)"
  local out
  out="$(jq -n -c --arg author author --arg head "$HEAD" \
    --argjson labels "$labels" --argjson reviews "$reviews" \
    --argjson required "$required" --argjson reviewers "$reviewers" \
    '{author: $author, head: $head, labels: $labels, reviews: $reviews,
      required: $required, reviewers: $reviewers}' | jq -c -f "$decide")"
  if [[ "$(jq -r .ok <<<"$out")" == "$want_ok" &&
    "$(jq -r '.approvers | join(",")' <<<"$out")" == "$want_approvers" ]]; then
    pass "decide: $name"
  else
    bad "decide: $name (got $out)"
  fi
}

L='["unsafe-review"]'
decision "approval of the head counts" true alice "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)"
decision "approval of an older commit is stale" false "" "$L" 1 '[]' \
  "$(review alice APPROVED $OLD 2026-01-01T00:00:00Z)"
decision "dismissed approval does not count" false "" "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 1)" \
  "$(review alice DISMISSED $HEAD 2026-01-02T00:00:00Z COLLABORATOR User 2)"
decision "changes requested after approval revokes it" false "" "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 1)" \
  "$(review alice CHANGES_REQUESTED $OLD 2026-01-02T00:00:00Z COLLABORATOR User 2)"
decision "approval after changes requested counts" true alice "$L" 1 '[]' \
  "$(review alice CHANGES_REQUESTED $OLD 2026-01-01T00:00:00Z COLLABORATOR User 1)" \
  "$(review alice APPROVED $HEAD 2026-01-02T00:00:00Z COLLABORATOR User 2)"
decision "a later comment does not revoke an approval" true alice "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 1)" \
  "$(review alice COMMENTED $HEAD 2026-01-02T00:00:00Z COLLABORATOR User 2)"
decision "same timestamp: the later review id wins" false "" "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 5)" \
  "$(review alice DISMISSED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 6)"
decision "self-approval does not count" false "" "$L" 1 '[]' \
  "$(review author APPROVED $HEAD 2026-01-01T00:00:00Z OWNER)"
decision "a bot does not count" false "" "$L" 1 '[]' \
  "$(review helper APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR Bot)"
decision "a non-collaborator does not count" false "" "$L" 1 '[]' \
  "$(review drive-by APPROVED $HEAD 2026-01-01T00:00:00Z CONTRIBUTOR)"
decision "owners and members count" true "member,owner" "$L" 2 '[]' \
  "$(review owner APPROVED $HEAD 2026-01-01T00:00:00Z OWNER)" \
  "$(review member APPROVED $HEAD 2026-01-01T00:00:00Z MEMBER)"
decision "policy reviewers restrict who counts" true bob "$L" 1 '["bob"]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)" \
  "$(review bob APPROVED $HEAD 2026-01-01T00:00:00Z)"
decision "too few approvals" false alice "$L" 2 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)"
decision "no label" false alice '[]' 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)"

# ---- the gate against git histories and a fake API ------------------------

mkdir -p "$work/bin"
cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
# Fake `gh api` for the gate tests: serves $FAKE/pr.json and
# $FAKE/reviews-<page>.json, and fails when $FAKE/fail-reviews exists.
[[ "$1" == api ]] || exit 2
case "$2" in
  */reviews\?*)
    [[ -e "$FAKE/fail-reviews" ]] && { echo "HTTP 502" >&2; exit 1; }
    page="${2##*page=}"
    cat "$FAKE/reviews-$page.json" 2>/dev/null || echo '[]' ;;
  */pulls/*) cat "$FAKE/pr.json" ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$work/bin/gh"

export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export GIT_CONFIG_NOSYSTEM=1 HOME="$work/home"
mkdir -p "$HOME"
git config --global init.defaultBranch main
git config --global advice.detachedHead false

# A fresh origin and clone; the clone is the gate's checkout.
fresh() {
  rm -rf "$work/origin.git" "$work/w" "$work/fake"
  git init -q --bare "$work/origin.git"
  git clone -q "$work/origin.git" "$work/w" 2>/dev/null
  mkdir -p "$work/fake"
  cd "$work/w"
  echo readme >README
  git add README && git commit -q -m root
  git push -q origin HEAD:main
}

commit() { # commit FILE CONTENT MESSAGE
  mkdir -p "$(dirname "$1")"
  printf '%s\n' "$2" >"$1"
  git add "$1" && git commit -q -m "$3"
}

policy() { # policy APPROVALS REVIEWERS_TOML
  commit governance/unsafe-allowlist.toml \
    "$(printf '[review]\napprovals = %s\nreviewers = %s' "$1" "$2")" policy
}

# publish: push the current HEAD as PR 7's head and write pr.json.
publish() { # publish [LABELS_JSON] [STATE]
  local head
  head="$(git rev-parse HEAD)"
  git push -q -f origin "HEAD:refs/pull/7/head"
  jq -n --arg h "$head" --argjson l "${1:-[\"unsafe-review\"]}" --arg s "${2:-open}" \
    '{state: $s, head: {sha: $h}, base: {ref: "main"}, user: {login: "author"},
      labels: [$l[] | {name: .}]}' >"$work/fake/pr.json"
  echo "$head"
}

approve() { # approve LOGIN COMMIT [PAGE]
  review "$1" APPROVED "$2" 2030-01-01T00:00:00Z COLLABORATOR User 9999 |
    jq -s . >"$work/fake/reviews-${3:-1}.json"
}

# gate NAME WANT_EXIT WANT_TEXT [HEAD_SHA]
run_gate() {
  local name="$1" want="$2" text="$3" head="${4:-$(jq -r .head.sha "$work/fake/pr.json")}"
  local out code=0
  out="$(cd "$work/w" && PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r PR=7 \
    HEAD_SHA="$head" GH_TOKEN=x DECIDE="$decide" GITHUB_STEP_SUMMARY=/dev/null \
    bash "$gate" 2>&1)" || code=$?
  if [[ "$code" == "$want" ]] && grep -qF -- "$text" <<<"$out"; then
    pass "gate: $name"
  else
    bad "gate: $name (exit $code, wanted $want and '$text'):"
    printf '    %s\n' "${out//$'\n'/$'\n    '}" >&2
  fi
}

# No watched change.
fresh
git checkout -q -b pr && commit src.rs "fn main() {}" code
publish >/dev/null
run_gate "no watched change: not needed" 0 "no unsafe review needed"

# A watched change: needs label and approval; a re-run reads the
# current labels and reviews, not the event's.
fresh
policy 1 '[]' && git push -q origin HEAD:main
git checkout -q -b pr && commit unsafe-inventory.txt "kernel x unsafe-block 1" inv
h="$(publish '[]')"
run_gate "watched change without label or approval fails" 1 "label | **missing**"
publish >/dev/null
approve alice "$h"
run_gate "re-run after label and approval passes" 0 "Unsafe review complete"
run_gate "a run for a superseded head fails closed" 1 "the run for the new head decides" "$OLD"
publish '["unsafe-review"]' closed >/dev/null
run_gate "a closed PR fails closed" 1 "is closed"

# Criss-cross history, as in the KOS stack: the child merged the policy
# PR and main separately; the policy PR later merged a newer main and
# landed. Several merge bases; the child changes no watched file itself.
fresh
git checkout -q -b policy && policy 1 '[]' && commit unsafe-inventory.txt "kernel a 1" inv
p1="$(git rev-parse HEAD)"
git checkout -q main && commit docs.md "main 1" m1 && m1="$(git rev-parse HEAD)"
git checkout -q -b child "$p1" && git merge -q --no-edit "$m1" && commit child.rs "safe" child
git checkout -q main && commit docs2.md "main 2" m2
git checkout -q policy && git merge -q --no-edit main
git checkout -q main && git merge -q --no-ff --no-edit policy && git push -q origin HEAD:main
git checkout -q child
publish '[]' >/dev/null
bases="$(git merge-base --all origin/main child | wc -l)"
if (( bases > 1 )); then pass "criss-cross fixture has $bases merge bases"; else bad "criss-cross fixture has $bases merge base"; fi
run_gate "criss-cross: no watched change once the policy PR landed" 0 "no unsafe review needed"

# Renames and deletions of watched files are changes.
fresh
policy 1 '[]' && commit unsafe-inventory.txt "kernel a 1" inv && git push -q origin HEAD:main
git checkout -q -b pr && git mv unsafe-inventory.txt old-inventory.txt && git commit -q -m mv
publish '[]' >/dev/null
run_gate "moving a watched file away is a change" 1 "unsafe-inventory.txt"
git reset -q --hard origin/main && git rm -q governance/unsafe-allowlist.toml && git commit -q -m rm
publish '[]' >/dev/null
run_gate "deleting the policy is a change" 1 "governance/unsafe-allowlist.toml"

# Conflicts fail closed.
fresh
commit unsafe-inventory.txt "base version" inv0 && git push -q origin HEAD:main
git checkout -q -b pr && commit unsafe-inventory.txt "pr version" inv1
git checkout -q main && commit unsafe-inventory.txt "main version" inv2 && git push -q origin HEAD:main
git checkout -q pr && publish >/dev/null
run_gate "a conflicting PR fails closed" 1 "conflicts with main"

# The base is read at run time: once main has the same change, merging
# the PR changes nothing, whatever base the event recorded.
fresh
git checkout -q -b pr && commit unsafe-inventory.txt "kernel a 1" inv
publish '[]' >/dev/null
run_gate "before the base moves: review needed" 1 "label | **missing**"
git checkout -q main && commit unsafe-inventory.txt "kernel a 1" same && git push -q origin HEAD:main
git checkout -q pr
run_gate "after the base gained the same change: not needed" 0 "no unsafe review needed"

# Policy comes from the base, never the PR; bootstrap uses the built-in floor.
fresh
policy 2 '[]' && git push -q origin HEAD:main
git checkout -q -b pr && policy 1 '[]'
h="$(publish)"
approve alice "$h"
run_gate "the PR cannot lower the base's approval count" 1 "2 approval(s)"
fresh
git checkout -q -b pr && policy 1 '["mallory"]'
h="$(publish)"
approve alice "$h"
run_gate "bootstrap ignores the PR's own reviewer list" 0 "built-in default"
fresh
policy 1 '["bob"]' && git push -q origin HEAD:main
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
approve alice "$h"
run_gate "the base's reviewer list is enforced" 1 "is not in [review] reviewers"
approve bob "$h"
run_gate "a listed reviewer counts" 0 "Unsafe review complete"

# More than 100 reviews: the deciding approval is on page 3.
fresh
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
for p in 1 2; do
  for i in $(seq 1 100); do review "c$p-$i" COMMENTED "$h" 2029-01-01T00:00:00Z; done |
    jq -s . >"$work/fake/reviews-$p.json"
done
approve alice "$h" 3
run_gate "an approval on review page 3 counts" 0 "201 review(s) read"
MAX_REVIEW_PAGES=2 run_gate "too many review pages fail closed" 1 "refusing to decide on a partial list"
touch "$work/fake/fail-reviews"
run_gate "a review API failure fails closed" 1 "cannot read review page 1"

cd "$root"
{
  echo "## Unsafe-review gate tests"
  echo
  echo "| Case | Result |"
  echo "|---|---|"
  printf '%s\n' "${results[@]}"
} >>"$summary"
if [[ "$failed" != 0 ]]; then
  echo "unsafe-review gate tests: FAILED" >&2
  exit 1
fi
echo "unsafe-review gate tests: all ${#results[@]} passed"
