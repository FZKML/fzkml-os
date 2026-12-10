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

# ---- the workflows ------------------------------------------------------
# unsafe-review.yml is the trusted verdict: pull_request_target, so GitHub
# runs it as the base branch has it, and it must never run PR content.
# unsafe-review-advisory.yml reacts to reviews at once, without authority.

wfdir="$root/.github/workflows"
wf_check() { # wf_check FILE NAME PYTHON_EXPRESSION_ON_w
  local file="$wfdir/$1"
  if [[ ! -f "$file" ]]; then bad "workflow $1: $2 (file missing)"; return; fi
  if python3 -I - "$file" "$3" <<'PY'; then pass "workflow $1: $2"; else bad "workflow $1: $2"; fi
import re, sys
text = open(sys.argv[1]).read()
w = {"text": text}
# The few keys checked are simple enough to read without a YAML parser.
m = re.search(r"(?m)^permissions:\n((?:  .*\n)+)", text)
w["permissions"] = dict(re.findall(r"^  ([\w-]+): (\w+)", m.group(1), re.M)) if m else None
on = re.search(r"(?m)^on:\n((?:  .*\n)+)", text)
w["events"] = set(re.findall(r"^  ([\w-]+):", on.group(1), re.M)) if on else set()
def types(event):
    m = re.search(r"(?m)^  %s:\n(?:    (?!types).*\n)*    types: \[([^\]]*)\]" % event, text)
    return {t.strip() for t in m.group(1).split(",")} if m else set()
w["types"] = types
w["checkouts"] = re.findall(r"(?ms)uses: actions/checkout@\S+.*?(?=\n      - |\Z)", text)
sys.exit(0 if eval(sys.argv[2], {"re": re}, {"w": w}) else 1)
PY
}
T=unsafe-review.yml
A=unsafe-review-advisory.yml
# shellcheck disable=SC2016 # literal GitHub expressions, not shell
{
wf_check $T "only pull_request_target, into main" \
  'w["events"] == {"pull_request_target"} and re.search(r"(?m)^    branches: \[main\]$", w["text"])'
wf_check $T "re-runs on new commits, labels, edits (retarget)" \
  '{"opened","synchronize","reopened","labeled","unlabeled","edited"} <= w["types"]("pull_request_target")'
wf_check $T "token is read-only (contents, pull-requests)" \
  'w["permissions"] == {"contents": "read", "pull-requests": "read"}'
wf_check $T "checks out the base commit only, without the token" \
  'len(w["checkouts"]) == 1 and "ref: ${{ github.sha }}" in w["checkouts"][0] and "persist-credentials: false" in w["checkouts"][0]'
wf_check $T "never names PR content as a ref, path or script" \
  'not re.search(r"head\.ref|head\.repo|pull/\$\{\{|refs/pull|github\.head_ref|RUNNER_TEMP|git archive|\bmerge\b", w["text"].split("\njobs:")[1])'
wf_check $T "runs the base checkout's gate, pinned to the run's commit" \
  '"run: bash tools/ci/unsafe-review-gate.sh" in w["text"] and "GATE_SHA: ${{ github.sha }}" in w["text"]'
wf_check $T "job and check are named unsafe-review" \
  're.search(r"(?m)^  unsafe-review:\n    name: unsafe-review$", w["text"])'
wf_check $T "a newer event cancels an older run for the same PR" \
  '"group: unsafe-review-trusted-${{ github.event.pull_request.number }}" in w["text"] and "cancel-in-progress: true" in w["text"]'
wf_check $A "never pull_request_target (it runs PR content)" \
  '"pull_request_target" not in w["text"]'
wf_check $A "re-runs on new commits, labels and edits" \
  '{"opened","synchronize","reopened","labeled","unlabeled","edited"} <= w["types"]("pull_request")'
wf_check $A "re-runs when a review is submitted, edited or dismissed" \
  '{"submitted","edited","dismissed"} <= w["types"]("pull_request_review")'
wf_check $A "token is read-only (contents, pull-requests)" \
  'w["permissions"] == {"contents": "read", "pull-requests": "read"}'
wf_check $A "checkout does not keep the token" \
  'all("persist-credentials: false" in c for c in w["checkouts"])'
wf_check $A "the gate comes from the base commit" \
  '"BASE_SHA" in w["text"] and "RUNNER_TEMP/gate" in w["text"]'
wf_check $A "check name differs from the trusted one" \
  '"name: unsafe-review (advisory)" in w["text"] and not re.search(r"(?m)^    name: unsafe-review$", w["text"])'
wf_check $A "a newer event cancels an older run for the same PR" \
  '"group: unsafe-review-advisory-${{ github.event.pull_request.number }}" in w["text"] and "cancel-in-progress: true" in w["text"]'
}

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
decision "an approval dismissed later, then re-approved, counts" true alice "$L" 1 '[]' \
  "$(review alice APPROVED $OLD 2026-01-01T00:00:00Z COLLABORATOR User 1)" \
  "$(review alice DISMISSED $OLD 2026-01-02T00:00:00Z COLLABORATOR User 2)" \
  "$(review alice APPROVED $HEAD 2026-01-03T00:00:00Z COLLABORATOR User 3)"
decision "an app or organization account does not count" false "" "$L" 1 '[]' \
  "$(review app APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR Organization)"
decision "a review with no account (deleted user) does not count" false "" "$L" 1 '[]' \
  '{"user":null,"state":"APPROVED","commit_id":"'$HEAD'","submitted_at":"2026-01-01T00:00:00Z","author_association":"COLLABORATOR","id":1}'
decision "an approval with no commit id does not count" false "" "$L" 1 '[]' \
  '{"user":{"login":"alice","type":"User"},"state":"APPROVED","submitted_at":"2026-01-01T00:00:00Z","author_association":"COLLABORATOR","id":1}'
decision "an approval with no account type does not count" false "" "$L" 1 '[]' \
  '{"user":{"login":"alice"},"state":"APPROVED","commit_id":"'$HEAD'","submitted_at":"2026-01-01T00:00:00Z","author_association":"COLLABORATOR","id":1}'
decision "one independent approval among ineligible ones counts once" true carol "$L" 1 '[]' \
  "$(review author APPROVED $HEAD 2026-01-01T00:00:00Z OWNER User 1)" \
  "$(review ci-bot APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR Bot 2)" \
  "$(review dave APPROVED $OLD 2026-01-01T00:00:00Z COLLABORATOR User 3)" \
  "$(review carol APPROVED $HEAD 2026-01-01T00:00:00Z MEMBER User 4)"

# ---- the gate against git histories and a fake API ------------------------

mkdir -p "$work/bin"
cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
# Fake `gh api [-i] ENDPOINT` for the gate tests, shaped like the real one.
#   repos/R/pulls/N            $FAKE/pr.json; from the second read on,
#                              $FAKE/pr-later.json when it exists
#   -i repos/R/pulls/N/reviews?per_page=100&page=P
#                              headers, a blank line, $FAKE/reviews-P.json
#                              ('[]' if absent). A Link rel="next" header is
#                              sent only when reviews-(P+1).json exists. The
#                              status line is $FAKE/status-P if present.
# $FAKE/fail-reviews makes review reads fail like a network error;
# $FAKE/on-reviews (a bash script) runs once, before page 1 is served, to
# change the world in the middle of an evaluation.
[[ "$1" == api ]] || { echo "fake gh: only 'api'" >&2; exit 2; }
shift
include=0 endpoint=""
for a in "$@"; do
  case "$a" in
    -i|--include) include=1 ;;
    -*) echo "fake gh: unexpected flag $a" >&2; exit 2 ;;
    *) [[ -z "$endpoint" ]] || { echo "fake gh: two endpoints" >&2; exit 2; }
       endpoint="$a" ;;
  esac
done
echo "$include $endpoint" >>"$FAKE/calls"
case "$endpoint" in
  repos/*/pulls/*/reviews\?*)
    [[ -e "$FAKE/fail-reviews" ]] && { echo "gh: HTTP 502: Bad Gateway" >&2; exit 1; }
    (( include )) || { echo "fake gh: reviews must be read with -i" >&2; exit 2; }
    page="${endpoint##*page=}"
    if [[ "$page" == 1 && -e "$FAKE/on-reviews" ]]; then
      bash "$FAKE/on-reviews" >/dev/null 2>&1; rm -f "$FAKE/on-reviews"
    fi
    printf '%s\r\n' "$(cat "$FAKE/status-$page" 2>/dev/null || echo 'HTTP/2.0 200 OK')"
    printf 'Content-Type: application/json; charset=utf-8\r\n'
    if [[ -e "$FAKE/reviews-$((page + 1)).json" ]]; then
      printf 'Link: <https://api.github.com/x?per_page=100&page=%s>; rel="next", <https://api.github.com/x?page=99>; rel="last"\r\n' "$((page + 1))"
    fi
    printf '\r\n'
    cat "$FAKE/reviews-$page.json" 2>/dev/null || echo '[]' ;;
  repos/*/pulls/[0-9]*)
    n="$(cat "$FAKE/pr-reads" 2>/dev/null || echo 0)"
    echo $((n + 1)) >"$FAKE/pr-reads"
    if (( n >= 1 )) && [[ -e "$FAKE/pr-later.json" ]]; then cat "$FAKE/pr-later.json"
    else cat "$FAKE/pr.json"; fi ;;
  *) echo "fake gh: unexpected endpoint $endpoint" >&2; exit 2 ;;
esac
EOF
chmod +x "$work/bin/gh"

export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export GIT_CONFIG_NOSYSTEM=1 HOME="$work/home"
# Every git command below must act on the throwaway repositories in $work,
# never on the checkout running the tests: work from inside $work, and stop
# git from finding a repository above it.
export GIT_CEILING_DIRECTORIES="$work"
cd "$work"
mkdir -p "$HOME"
git config --global init.defaultBranch main
git config --global advice.detachedHead false

# A fresh origin and clone; the clone is the gate's checkout.
fresh() {
  rm -rf "$work/origin.git" "$work/w" "$work/fake"
  git init -q --bare "$work/origin.git"
  git clone -q "$work/origin.git" "$work/w" 2>/dev/null
  mkdir -p "$work/fake"
  cd "$work/w" || exit 1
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
publish() { # publish [LABELS_JSON] [STATE] [BASE_REF]
  local head
  head="$(git rev-parse HEAD)"
  git push -q -f origin "HEAD:refs/pull/7/head"
  rm -f "$work/fake/pr-later.json"
  jq -n --arg h "$head" --argjson l "${1:-[\"unsafe-review\"]}" --arg s "${2:-open}" \
    --arg b "${3:-main}" \
    '{state: $s, head: {sha: $h}, base: {ref: $b}, user: {login: "author"},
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
  rm -f "$work/fake/pr-reads" "$work/fake/calls"
  : >"$work/summary"
  out="$(cd "$work/w" && PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r PR=7 \
    HEAD_SHA="$head" GATE_SHA="${GATE_SHA:-}" GH_TOKEN=x DECIDE="$decide" \
    GITHUB_STEP_SUMMARY="$work/summary" bash "$gate" 2>&1)" || code=$?
  out+=$'\n'"$(cat "$work/summary")"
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
run_gate "watched change without label or approval fails" 1 "**Missing:** the \`unsafe-review\` label; 1 more approval(s)"
publish >/dev/null
approve alice "$h"
run_gate "re-run after label and approval passes" 0 "Unsafe review complete"
run_gate "a run for a superseded head is no decision" 2 "the run for the new head decides" "$OLD"
publish '["unsafe-review"]' closed >/dev/null
run_gate "a closed PR is no decision" 2 "is closed"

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
run_gate "before the base moves: review needed" 1 "| Label | **missing** |"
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
run_gate "an approval on review page 3 counts" 0 "| Reviews read | 201 on 3 page(s) |"
MAX_REVIEW_PAGES=2 run_gate "too many review pages: no decision" 2 "refusing to decide on a partial list"
touch "$work/fake/fail-reviews"
run_gate "a review API failure is no decision" 2 "cannot read review page 1"
rm "$work/fake/fail-reviews"
echo 'HTTP/2.0 500 Internal Server Error' >"$work/fake/status-2"
run_gate "an HTTP error status on a later page is no decision" 2 "review page 2: HTTP/2.0 500"
rm "$work/fake/status-2"
if grep -qv '^1 repos/o/r/pulls/7/reviews' <(grep reviews "$work/fake/calls"); then
  bad "gate: reviews are always read with headers (-i)"
else pass "gate: reviews are always read with headers (-i)"; fi

# The exact page boundary: 50 full pages and no Link rel="next" is a
# complete list of 5000; one review more is an overflow, not a pass.
fresh
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
for p in $(seq 1 50); do
  jq -n -c --arg h "$h" --argjson p "$p" '[range(100) | {user: {login: "c\($p)-\(.)", type: "User"},
    state: "COMMENTED", commit_id: $h, submitted_at: "2029-01-01T00:00:00Z",
    author_association: "COLLABORATOR", id: ($p * 1000 + .)}]' >"$work/fake/reviews-$p.json"
done
jq -c --arg h "$h" '.[99] = {user: {login: "alice", type: "User"}, state: "APPROVED", commit_id: $h,
  submitted_at: "2030-01-01T00:00:00Z", author_association: "COLLABORATOR", id: 99999}' \
  "$work/fake/reviews-50.json" >"$work/fake/r" && mv "$work/fake/r" "$work/fake/reviews-50.json"
run_gate "exactly 5000 reviews on 50 pages is complete" 0 "| Reviews read | 5000 on 50 page(s) |"
review late COMMENTED "$h" 2030-02-01T00:00:00Z | jq -s . >"$work/fake/reviews-51.json"
run_gate "review 5001 (a 51st page) is no decision" 2 "more than 5000 reviews"

# Malformed API data is no decision, never a verdict.
fresh
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
cp "$work/fake/pr.json" "$work/fake/pr.good"
echo 'not json' >"$work/fake/pr.json"
run_gate "a PR that is not JSON is no decision" 2 "malformed data" "$h"
jq -c 'del(.head)' "$work/fake/pr.good" >"$work/fake/pr.json"
run_gate "a PR without a head is no decision" 2 "malformed data" "$h"
jq -c '.head.sha = "abc"' "$work/fake/pr.good" >"$work/fake/pr.json"
run_gate "a head that is not a commit id is no decision" 2 "is not a commit id" "$h"
jq -c '.labels = "unsafe-review"' "$work/fake/pr.good" >"$work/fake/pr.json"
run_gate "labels that are not a list are no decision" 2 "malformed data" "$h"
cp "$work/fake/pr.good" "$work/fake/pr.json"
echo '{"message": "Not Found"}' >"$work/fake/reviews-1.json"
run_gate "a review page that is an object is no decision" 2 "is not a list of reviews"
echo '[1, "x"]' >"$work/fake/reviews-1.json"
run_gate "a review page of non-objects is no decision" 2 "is not a list of reviews"
echo '[{"user": null, "state": "APPROVED", "commit_id": "'"$h"'", "submitted_at": "2030-01-01T00:00:00Z", "author_association": "COLLABORATOR", "id": 1}]' \
  >"$work/fake/reviews-1.json"
run_gate "a deleted reviewer's approval is reported, not counted" 1 "| (deleted account) | reviewer account no longer exists |"

# Reviews as they are at run time: a dismissal or a removed label after a
# passing run makes the next run fail; stale and self-approvals are named.
fresh
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
approve alice "$h"
run_gate "an independent approval of the current head passes" 0 "| @alice | approved the head |"
{ review alice APPROVED "$h" 2030-01-01T00:00:00Z COLLABORATOR User 1
  review alice DISMISSED "$h" 2030-01-02T00:00:00Z COLLABORATOR User 2; } | jq -s . >"$work/fake/reviews-1.json"
run_gate "after the approval is dismissed the next run fails" 1 "| @alice | latest review is dismissed |"
approve alice "$h"
publish '[]' >/dev/null
run_gate "after the label is removed the next run fails" 1 "**Missing:** the \`unsafe-review\` label."
publish >/dev/null
{ review alice APPROVED "$OLD" 2030-01-01T00:00:00Z COLLABORATOR User 1
  review author APPROVED "$h" 2030-01-01T00:00:00Z OWNER User 2; } | jq -s . >"$work/fake/reviews-1.json"
run_gate "a stale approval is named" 1 "stale: approved ${OLD:0:12}, not the head ${h:0:12}"
run_gate "a self-approval is named" 1 "| @author | is the PR author (self-approval) |"

# The PR or the base changing during the evaluation is no decision.
approve alice "$h"
jq -c '.head.sha = "'"$OLD"'"' "$work/fake/pr.json" >"$work/fake/pr-later.json"
run_gate "a push during evaluation is no decision" 2 "changed head or base during evaluation"
jq -c '.base.ref = "other"' "$work/fake/pr.json" >"$work/fake/pr-later.json"
run_gate "a retarget during evaluation is no decision" 2 "changed head or base during evaluation"
rm "$work/fake/pr-later.json"
cat >"$work/fake/on-reviews" <<EOF
cd "$work" && rm -rf mover && git clone -q origin.git mover && cd mover &&
  echo moved >moved.txt && git add moved.txt && git commit -q -m moved && git push -q origin HEAD:main
EOF
run_gate "the base moving during evaluation is no decision" 2 "during evaluation; re-run this job"
run_gate "the re-run after the base moved decides" 0 "Unsafe review complete"

# Stacked PRs: judged against the branch they target, and again when
# retargeted (the `edited` event re-runs the trusted check).
fresh
git checkout -q -b parent && commit unsafe-inventory.txt "parent unsafe" inv && git push -q origin HEAD:parent
git checkout -q -b child && commit child.rs "safe" child
h="$(publish '[]' open parent)"
run_gate "a stacked PR that adds no unsafe change over its parent: not needed" 0 "no unsafe review needed"
publish '[]' open main >/dev/null
run_gate "the same PR retargeted to main carries the parent's change" 1 "Merging changes: unsafe-inventory.txt"

# The trusted run pins the gate: a base whose gate differs from the
# workflow's own commit (GATE_SHA) is no decision; a base that moved
# without touching the gate is evaluated normally.
fresh
commit tools/ci/unsafe-review-decide.jq "v1" gate && git push -q origin HEAD:main
g="$(git rev-parse HEAD)"
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
approve alice "$h"
git checkout -q main && commit docs.md "unrelated" docs && git push -q origin HEAD:main
git checkout -q pr
GATE_SHA="$g" run_gate "base moved, gate unchanged: decided" 0 "| Gate | \`$g\` |"
git checkout -q main && commit tools/ci/unsafe-review-decide.jq "v2" gate2 && git push -q origin HEAD:main
git checkout -q pr
GATE_SHA="$g" run_gate "the gate changed on the base since this run started: no decision" 2 "the gate on main changed"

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
