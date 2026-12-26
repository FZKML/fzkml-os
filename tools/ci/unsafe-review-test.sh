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
import os, re, sys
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
w["jobs"] = text.split("\njobs:", 1)[1] if "\njobs:" in text else ""
# The file without comment and blank lines, and the file it must be.
w["code"] = "".join(l + "\n" for l in text.split("\n")
                    if l.strip() and not l.lstrip().startswith("#"))
w["want"] = os.environ.get("WANT_WORKFLOW")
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
wf_check $T "builds the unsafe audit from its own manifest in the base checkout and hands it to the gate" \
  '"cargo build --release --locked --manifest-path tools/unsafe-audit/Cargo.toml -p fzkml-unsafe-audit" in w["text"] and "AUDIT=$PWD/target/release/fzkml-unsafe-audit" in w["text"] and "REAL_CARGO=$(rustup which cargo)" in w["text"] and "REAL_RUSTC=$(rustup which rustc)" in w["text"]'
wf_check $T "the job is exactly checkout, build, gate, and the gate step is last" \
  'len(re.findall(r"(?m)^\s*-\s", w["jobs"])) == 3 and len(re.findall(r"uses\s*:", w["jobs"])) == 1 and w["jobs"].rstrip().endswith("\n        run: bash tools/ci/unsafe-review-gate.sh")'
# The whole file, line for line: no trigger, default, shell, working
# directory, environment or condition that could change what the gate step
# runs or how its result counts, however the YAML is spelled (quoted keys).
# A change to the workflow must change this text too.
want_workflow='
name: unsafe-review
on:
  pull_request_target:
    branches: [main]
    types: [opened, synchronize, reopened, labeled, unlabeled, edited]
permissions:
  contents: read
  pull-requests: read
concurrency:
  group: unsafe-review-trusted-${{ github.event.pull_request.number }}
  cancel-in-progress: true
jobs:
  unsafe-review:
    name: unsafe-review
    runs-on: ubuntu-24.04
    timeout-minutes: 25
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          ref: ${{ github.sha }}
          fetch-depth: 0
          persist-credentials: false
      - name: Build the unsafe audit from the base commit
        run: |
          rustup toolchain install
          cargo build --release --locked --manifest-path tools/unsafe-audit/Cargo.toml -p fzkml-unsafe-audit
          {
            echo "AUDIT=$PWD/target/release/fzkml-unsafe-audit"
            echo "REAL_CARGO=$(rustup which cargo)"
            echo "REAL_RUSTC=$(rustup which rustc)"
          } >> "$GITHUB_ENV"
      - name: Require unsafe review when merging would change unsafe code
        env:
          GH_TOKEN: ${{ github.token }}
          REPO: ${{ github.repository }}
          PR: ${{ github.event.pull_request.number }}
          HEAD_SHA: ${{ github.event.pull_request.head.sha }}
          GATE_SHA: ${{ github.sha }}
        run: bash tools/ci/unsafe-review-gate.sh
'
WANT_WORKFLOW="${want_workflow#$'\n'}" wf_check $T "the workflow is exactly the expected trigger, permissions and checkout, build and gate steps" \
  'w["want"] and w["code"] == w["want"]'
wf_check $T "only printable ASCII and line feeds (no line break YAML sees inside a comment)" \
  're.fullmatch(r"[ -~\n]*", w["text"])'
wf_check $T "no defaults, shell, working directory or workflow-wide env" \
  'not re.search(r"(?m)^\s*[\x22\x27]?(defaults|shell|working-directory)[\x22\x27]?\s*:|^[\x22\x27]?env[\x22\x27]?\s*:|^\s*(-\s+)?[\x22\x27?]", w["text"])'
wf_check $T "the job's result is the gate's: no if, continue-on-error or ||" \
  'not re.search(r"\bif\s*:|continue-on-error|\|\||\bgit\b", w["jobs"])'
wf_check $T "the PR head is named once, as the gate's HEAD_SHA" \
  'w["jobs"].count("pull_request.head") == 1 and "HEAD_SHA: ${{ github.event.pull_request.head.sha }}" in w["jobs"]'
wf_check $T "the gate step does not skip the audit" \
  '(lambda v: v and all(x == "$PWD/target/release/fzkml-unsafe-audit" for x in v))(re.findall(r"\bAUDIT\s*[:=]\s*[\"\x27]?([^\s\"\x27]+)", w["text"]))'
wf_check $A "the advisory run says it skips the audit" \
  '"AUDIT: skip" in w["text"]'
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
wf_check $A "report-only mode is switched only by the repository variable" \
  '"ENFORCE: ${{ vars.UNSAFE_REVIEW_ENFORCE == \x27true\x27 && \x27true\x27 || \x27false\x27 }}" in w["text"] and w["text"].count("ENFORCE:") == 1'
wf_check $A "the gate step's result is not hidden by continue-on-error" \
  '"continue-on-error" not in w["text"]'
# The gate step's own script, run against a stub gate: exit 1 passes only
# in report mode, and every other failure (2, no decision) still fails.
adv_run() { # adv_run GATE_EXIT ENFORCE -> prints "STEP_EXIT OUTPUT"
  local d="$work/adv" code=0
  rm -rf "$d" && mkdir -p "$d/gate/tools/ci"
  printf 'exit %s\n' "$1" >"$d/gate/tools/ci/unsafe-review-gate.sh"
  python3 -I - "$wfdir/$A" >"$d/step.sh" <<'PY' || return 1
import re, sys
t = open(sys.argv[1]).read()
m = re.search(r"(?m)^        id: gate\n(?:        (?!run:).*\n|          .*\n)*?        run: \|\n((?:          .*\n|\n)+)", t)
if not m:
    sys.exit(1)
print("\n".join(l[10:] for l in m.group(1).splitlines()))
PY
  : >"$d/out"
  (cd "$d" && RUNNER_TEMP="$d" GITHUB_OUTPUT="$d/out" ENFORCE="$2" bash -e "$d/step.sh") >/dev/null 2>&1 || code=$?
  echo "$code $(cat "$d/out")"
}
for c in "0 false:0 status=0" "1 false:0 status=1" "2 false:2 status=2" "124 false:124 status=124" \
  "0 true:0 status=0" "1 true:1 status=1" "2 true:2 status=2"; do
  got="$(adv_run "${c%% *}" "$(cut -d' ' -f2 <<<"${c%%:*}")")"
  if [[ "$got" == "${c#*:}" ]]; then pass "workflow $A: gate exit ${c%%:*} (ENFORCE) gives step exit and output ${c#*:}"
  else bad "workflow $A: gate exit ${c%%:*} (ENFORCE) gave '$got', wanted '${c#*:}'"; fi
done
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
    --argjson signoffs "${SIGNOFFS:-[]}" --argjson cr "${COUNT_REVIEWS:-true}" \
    '{author: $author, head: $head, labels: $labels, reviews: $reviews,
      required: $required, reviewers: $reviewers, signoffs: $signoffs,
      count_reviews: $cr}' | jq -c -f "$decide")"
  if [[ "$(jq -r .ok <<<"$out")" == "$want_ok" &&
    "$(jq -r '.approvers | join(",")' <<<"$out")" == "$want_approvers" ]]; then
    pass "decide: $name"
  else
    bad "decide: $name (got $out)"
  fi
}

L='["unsafe-review"]'
# While agents act with the maintainer's account, its approval of someone
# else's PR proves nothing: with count_reviews false only signatures count.
COUNT_REVIEWS=false decision "count_reviews false: an owner's approval of another's PR does not count" false "" "$L" 1 '[]' \
  "$(review maint APPROVED $HEAD 2026-01-01T00:00:00Z OWNER)"
COUNT_REVIEWS=false SIGNOFFS='["maint"]' decision "count_reviews false: a signed sign-off counts" true maint "$L" 1 '[]' \
  "$(review maint APPROVED $HEAD 2026-01-01T00:00:00Z OWNER)"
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
decision "a reviewer's latest review is by time, not by id" false "" "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 9)" \
  "$(review alice CHANGES_REQUESTED $OLD 2026-01-02T00:00:00Z COLLABORATOR User 3)"
decision "same timestamp: the later id wins whatever the input order" true alice "$L" 1 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 6)" \
  "$(review alice DISMISSED $HEAD 2026-01-01T00:00:00Z COLLABORATOR User 5)"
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

# Signed sign-offs (the gate verified the signature; here only counting).
SIGNOFFS='["author"]' decision "a signed sign-off counts, also the author's" true author "$L" 1 '[]'
SIGNOFFS='["author"]' decision "a signed sign-off still needs the label" false author '[]' 1 '[]'
SIGNOFFS='["alice"]' decision "signing and approving counts one person once" false alice "$L" 2 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)"
SIGNOFFS='["author"]' decision "a sign-off plus another approval makes two" true "alice,author" "$L" 2 '[]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)"
SIGNOFFS='["author"]' decision "the base's reviewer list also binds signers" false "" "$L" 1 '["bob"]'
decision "no sign-off input: reviews only" false "" "$L" 1 '[]'
SIGNOFFS='["alice"]' decision "a login that differs only in case is one person" false alice "$L" 2 '[]' \
  "$(review Alice APPROVED $HEAD 2026-01-01T00:00:00Z)"
SIGNOFFS='["alice"]' decision "the reviewer list matches logins without case" true alice "$L" 1 '["Alice"]'
decision "a listed reviewer's approval counts whatever the case" true alice "$L" 1 '["Alice"]' \
  "$(review alice APPROVED $HEAD 2026-01-01T00:00:00Z)"
decision "the author's approval under another case is still self-approval" false "" "$L" 1 '[]' \
  "$(review Author APPROVED $HEAD 2026-01-01T00:00:00Z)"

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
# `--jq EXPR` filters the body with jq, as gh does. $FAKE/fail-pr makes PR
# reads fail; $FAKE/fail-reviews makes review reads fail like a network error;
# $FAKE/on-reviews (a bash script) runs once, before page 1 is served, to
# change the world in the middle of an evaluation.
[[ "$1" == api ]] || { echo "fake gh: only 'api'" >&2; exit 2; }
shift
include=0 endpoint="" jq_expr=""
while (( $# )); do
  case "$1" in
    -i|--include) include=1 ;;
    --jq) jq_expr="$2"; shift ;;
    -*) echo "fake gh: unexpected flag $1" >&2; exit 2 ;;
    *) [[ -z "$endpoint" ]] || { echo "fake gh: two endpoints" >&2; exit 2; }
       endpoint="$1" ;;
  esac
  shift
done
if [[ -n "$jq_expr" ]]; then
  FAKE="$FAKE" "$0" api "$endpoint" | jq -r "$jq_expr"
  exit "${PIPESTATUS[0]}"
fi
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
    [[ -e "$FAKE/fail-pr" ]] && { echo '{"message":"Bad credentials"}'; echo "gh: HTTP 401" >&2; exit 1; }
    n="$(cat "$FAKE/pr-reads" 2>/dev/null || echo 0)"
    echo $((n + 1)) >"$FAKE/pr-reads"
    if (( n >= 1 )) && [[ -e "$FAKE/pr-later.json" ]]; then cat "$FAKE/pr-later.json"
    else cat "$FAKE/pr.json"; fi ;;
  *) echo "fake gh: unexpected endpoint $endpoint" >&2; exit 2 ;;
esac
EOF
chmod +x "$work/bin/gh"

# Fake fzkml-unsafe-audit, run by the gate inside the written-out merge
# result: AUDIT-STALE in the tree stands for an inventory that does not match
# the code, AUDIT-BROKEN for an audit that cannot run. It refuses to run in
# an environment the gate should have cleaned, or on a tree with links.
# `sites` reports each inventory line as a site spanning its whole file
# (none when the file is missing), including the files AUDIT-INCLUDES
# lists for it (FILE<TAB>INCLUDED per line).
cat >"$work/bin/fake-audit" <<'AUDIT'
#!/bin/bash
[[ "$1" == check || "$1" == sites ]] || exit 2
[[ -z "${GH_TOKEN:-}" && "$CARGO" == /bin/true && "$RUSTC" == /bin/true &&
   -n "${RUSTC_WRAPPER:-}" && -n "${RUSTC_WORKSPACE_WRAPPER:-}" &&
   "${CARGO_NET_OFFLINE:-}" == true && -n "${HOME:-}" && -n "${CARGO_HOME:-}" &&
   "$HOME" != "$CARGO_HOME" && -d "$HOME" && -d "$CARGO_HOME" &&
   -z "$(ls -A "$HOME")" && -z "$(ls -A "$CARGO_HOME")" && "$PATH" == /usr/bin:/bin ]] || {
  echo "fake audit: environment not cleaned"; exit 2; }
# Exactly the variables `env -i` passes (bash adds PWD, SHLVL and _).
names="$(env -0 | tr '\0\n' '\n ' | sed 's/=.*//' | grep -vxE 'PWD|SHLVL|_|OLDPWD' | sort | tr '\n' ' ')"
[[ "$names" == "CARGO CARGO_HOME CARGO_NET_OFFLINE CARGO_TERM_COLOR HOME PATH RUSTC RUSTC_WORKSPACE_WRAPPER RUSTC_WRAPPER " ]] || {
  echo "fake audit: environment not cleaned: $names"; exit 2; }
[[ -z "$(find . -type l)" ]] || { echo "fake audit: symbolic link in the tree"; exit 1; }
[[ -e AUDIT-BROKEN ]] && { echo "fake audit: cannot run"; exit 2; }
if [[ "$1" == sites ]]; then
  grep -v '^#' unsafe-inventory.txt 2>/dev/null | awk -F'\t' 'NF == 5' |
    while IFS= read -r l; do
      f="$(cut -f2 <<<"$l")"
      [[ -f "$f" ]] || continue
      inc="$(awk -F'\t' -v f="$f" '$1 == f { printf "\t%s", $2 }' AUDIT-INCLUDES 2>/dev/null)"
      printf '%s\t1\t%s%s\n' "$l" "$(( $(wc -l <"$f") > 0 ? $(wc -l <"$f") : 1 ))" "$inc"
    done
  exit 0
fi
[[ -e AUDIT-STALE ]] && { cat AUDIT-STALE; echo "violation: unsafe-inventory.txt is out of date"; exit 1; }
echo "unsafe policy: ok"
AUDIT
# A git that fails `merge-tree` like a corrupt repository when
# $FAKE/merge-tree-fails exists; everything else goes to the real git.
real_git="$(command -v git)"
cat >"$work/bin/git" <<EOF
#!/bin/bash
if [[ "\$1" == merge-tree && -e "\${FAKE:-/nonexistent}/merge-tree-fails" ]]; then
  echo "fatal: unable to read tree" >&2; exit 128
fi
exec "$real_git" "\$@"
EOF
chmod +x "$work/bin/git"
chmod +x "$work/bin/fake-audit"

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
  printf '* -text\n' >.gitattributes
  git add README .gitattributes && git commit -q -m root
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
  out="$(cd "$work/w" && LEAK_CANARY=1 PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r PR=7 \
    HEAD_SHA="$head" GATE_SHA="${GATE_SHA:-}" GH_TOKEN=x DECIDE="$decide" \
    AUDIT="${AUDIT-$work/bin/fake-audit}" REAL_CARGO=/bin/true REAL_RUSTC=/bin/true \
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
# A base [review] the gate cannot use is no decision, never a lower bar.
for review_toml in 'approvals = 0\nreviewers = []' 'approvals = true\nreviewers = []' \
  'approvals = 1\nreviewers = "x"' 'approvals = 1\nreviewers = []\ncount_reviews = "no"' \
  'approvals = 1\nreviewers = []\ncount_reviews = 0' 'approvals = 1\nreviewers = ["a b"]' \
  'approvals = 1\nreviewers = ["x/y"]' 'approvals = 1\nreviewers = [""]' \
  'approvals = 1\nreviewers = ["-"]' 'approvals = 1\nreviewers = ["-abc"]' '# none'; do
  fresh
  if [[ "$review_toml" == "# none" ]]; then commit governance/unsafe-allowlist.toml "# none" policy
  else commit governance/unsafe-allowlist.toml "$(printf "[review]\n%b" "$review_toml")" policy; fi
  git push -q origin HEAD:main
  git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
  h="$(publish)"
  approve alice "$h"
  run_gate "an invalid base [review] is no decision: $(printf "%b" "$review_toml" | tr '\n' ' ')" 2 "has no valid [review] section"
done
# A base policy tomllib cannot read never lowers the bar, even when the PR
# repairs it: the change script refuses the base's file before the gate's
# own [review] parse (whose fallback is then no decision) is reached.
fresh
commit governance/unsafe-allowlist.toml "$(printf '[review]\napprovals = 1\n[review')" policy
git push -q origin HEAD:main
git checkout -q -b pr && policy 1 '[]' && commit unsafe-inventory.txt "x" inv
h="$(publish)"
approve alice "$h"
run_gate "a base policy that is not TOML is not met, whatever approves" 1 "is not TOML 1.0 that Python's tomllib reads"
fresh
commit governance/unsafe-allowlist.toml "$(printf '[review]\napprovals = 1\nreviewers = []\ncount_reviews = false')" policy
git push -q origin HEAD:main
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
review maint APPROVED "$h" 2030-01-01T00:00:00Z OWNER User 9999 | jq -s . >"$work/fake/reviews-1.json"
run_gate "count_reviews = false: an owner's approval does not count" 1 "reviews do not count ([review] count_reviews = false)"
run_gate "count_reviews = false: says only sign-offs count" 1 "1 more signed sign-off(s) of this unsafe change"

# The toolchain decides what syntax compiles: changing it is a watched change.
fresh
commit rust-toolchain.toml "$(printf '[toolchain]\nchannel = "1.100.1"')" tc && git push -q origin HEAD:main
git checkout -q -b pr && commit rust-toolchain.toml "$(printf '[toolchain]\nchannel = "nightly-2026-12-07"')" nightly
publish >/dev/null
run_gate "a toolchain change needs a review" 1 "Merging changes: rust-toolchain.toml"
git checkout -q main && git checkout -q -b pr2 && commit rust-toolchain "nightly" legacy && publish >/dev/null
run_gate "so does the legacy rust-toolchain file" 1 "Merging changes: rust-toolchain"

# The check itself: a PR that changes the gate, the audit or what the audit
# is built from changes how unsafe code is checked, so it needs a sign-off.
git checkout -q main && git checkout -q -b pr3 && commit tools/ci/unsafe-review-gate.sh "exit 0" gate && publish >/dev/null
run_gate "a PR changing only the gate needs a sign-off" 1 "Merging changes: tools/ci/unsafe-review-gate.sh"
git checkout -q main && git checkout -q -b pr4 && commit tools/unsafe-audit/src/scan.rs "// nothing is unsafe" scan && publish >/dev/null
run_gate "so does one changing only the audit's source" 1 "Merging changes: tools/unsafe-audit/src/scan.rs"
fresh
lock() { # lock DEP_CHECKSUM OTHER_CHECKSUM
  commit Cargo.lock "$(printf '%s\n' 'version = 4' '' '[[package]]' 'name = "fzkml-unsafe-audit"' \
    'version = "0.1.0"' 'dependencies = ["syn"]' '' '[[package]]' 'name = "syn"' 'version = "2.0.0"' \
    'source = "registry+https://github.com/rust-lang/crates.io-index"' "checksum = \"$1\"" '' \
    '[[package]]' 'name = "other"' 'version = "1.0.0"' \
    'source = "registry+https://github.com/rust-lang/crates.io-index"' "checksum = \"$2\"")" lock
}
lock aa bb && git push -q origin HEAD:main
git checkout -q -b pr && lock aa cc && publish >/dev/null
run_gate "a lock change outside the audit's dependencies: not needed" 0 "no unsafe review needed"
git checkout -q main && git checkout -q -b pr2 && lock dd bb && publish >/dev/null
run_gate "a change to a package the audit is built from needs a sign-off" 1 "Merging changes: Cargo.lock"

# A CR that ends a TOML-compared file is not TOML 1.0: refused, not dropped.
fresh
git checkout -q -b pr
mkdir -p .cargo && printf '[alias]\nk = "build"\r' >.cargo/config.toml
git add .cargo/config.toml && git commit -q -m cr
publish >/dev/null
run_gate "a TOML-compared file ending in a bare CR fails" 1 "is not TOML 1.0"
# A TOML file the change cannot read is refused; the reason can quote a key
# from the PR, which reaches the summary only as plain characters.
fresh
git checkout -q -b pr
commit governance/unsafe-allowlist.toml "$(printf '%s\n' '["<img src=x onerror=alert(1)>"]' '["<img src=x onerror=alert(1)>"]')" dup
publish >/dev/null
run_gate "an unreadable watched TOML file fails" 1 "is not TOML 1.0"
if grep -qF '<img' "$work/summary"; then bad "gate: a TOML key in the refusal reaches the summary only escaped"
else pass "gate: a TOML key in the refusal reaches the summary only escaped"; fi

# Every file of the check is watched, workflows and the sign-off script too.
for f in .github/workflows/unsafe-review.yml .github/workflows/unsafe-review-advisory.yml tools/ci/unsafe-signoff.sh; do
  fresh
  git checkout -q -b pr && commit "$f" "# changed" check-file && publish >/dev/null
  run_gate "a PR changing only $f needs a sign-off" 1 "Merging changes: $f"
done
# A name with a tab and a newline could write entries of its own; a name
# with markup could reach the summary. Paths of the check must be plain.
fresh
git checkout -q -b pr
mkdir -p tools/unsafe-audit
tabname="tools/unsafe-audit/notes"$'\tq\n-\t'"tools/ci/unsafe-review-gate.sh"
mkdir -p "$(dirname "$tabname")" && printf 'x\n' >"$tabname"
git add tools/unsafe-audit && git commit -q -m tabname && publish >/dev/null
run_gate "a file of the check with a tab and newline in its name fails" 1 "has a name with a character outside"
fresh
git checkout -q -b pr
mkdir -p 'tools/unsafe-audit/<h2>Unsafe review: complete<'
printf 'x\n' >'tools/unsafe-audit/<h2>Unsafe review: complete</h2>'
git add tools/unsafe-audit && git commit -q -m markup && publish >/dev/null
run_gate "a file of the check with markup in its name fails" 1 "has a name with a character outside"
if grep -qF '<h2' "$work/summary"; then bad "gate: markup in a file name stays out of the summary"
else pass "gate: markup in a file name stays out of the summary"; fi
# The audit may not be built from a crate Cargo.lock does not pin.
fresh
git checkout -q -b pr
commit Cargo.lock "$(printf '%s\n' 'version = 4' '' '[[package]]' 'name = "fzkml-unsafe-audit"' \
  'version = "0.1.0"' 'dependencies = ["auditlib"]' '' '[[package]]' 'name = "auditlib"' 'version = "0.1.0"')" pathdep
publish >/dev/null
run_gate "the audit built from a path crate fails" 1 "a path or workspace crate whose code Cargo.lock does not pin"
# A git package counts as pinned only with the full commit in its source.
for gsrc in 'git+https://example.com/auditlib?branch=main' 'git+https://example.com/auditlib#abc123' \
  'git+https://example.com/auditlib#0123456789abcdef0123456789abcdef0123456X'; do
  fresh
  git checkout -q -b pr
  commit Cargo.lock "$(printf '%s\n' 'version = 4' '' '[[package]]' 'name = "fzkml-unsafe-audit"' \
    'version = "0.1.0"' 'dependencies = ["auditlib"]' '' '[[package]]' 'name = "auditlib"' 'version = "0.1.0"' \
    "source = \"$gsrc\"")" gitdep
  publish >/dev/null
  run_gate "the audit built from an unpinned git package fails: ${gsrc#*auditlib}" 1 "a git package whose commit Cargo.lock does not pin"
done
fresh
git checkout -q -b pr
commit Cargo.lock "$(printf '%s\n' 'version = 4' '' '[[package]]' 'name = "fzkml-unsafe-audit"' \
  'version = "0.1.0"' 'dependencies = ["auditlib"]' '' '[[package]]' 'name = "auditlib"' 'version = "0.1.0"' \
  'source = "git+https://example.com/auditlib?rev=0123456#0123456789abcdef0123456789abcdef01234567"')" gitdep
publish >/dev/null
run_gate "a git package pinned by its commit is an entry, not a refusal" 1 "Merging changes: Cargo.lock"
# A second package of the audit's name is refused, however it is reached.
for second in 'source = "git+https://example.com/x?branch=main"' \
  'source = "git+https://example.com/x#0123456789abcdef0123456789abcdef01234567"' ''; do
  fresh
  git checkout -q -b pr
  commit Cargo.lock "$(printf '%s\n' 'version = 4' '' '[[package]]' 'name = "fzkml-unsafe-audit"' \
    'version = "0.1.0"' 'dependencies = ["auditlib"]' '' '[[package]]' 'name = "auditlib"' 'version = "0.1.0"' \
    'source = "registry+https://github.com/rust-lang/crates.io-index"' "checksum = \"$(printf 'a%.0s' {1..64})\"" \
    'dependencies = ["fzkml-unsafe-audit 0.0.9"]' '' '[[package]]' 'name = "fzkml-unsafe-audit"' 'version = "0.0.9"' \
    "$second")" selfdep
  publish >/dev/null
  run_gate "a second fzkml-unsafe-audit package is refused: ${second:-path}" 1 "the audit may not depend on a package of its own name"
done
# The root manifest's [profile] builds the audit: it is watched.
fresh
commit Cargo.toml "$(printf '[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3')" ws && git push -q origin HEAD:main
git checkout -q -b pr && commit Cargo.toml "$(printf '[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\ndebug-assertions = false')" prof
publish >/dev/null
run_gate "a profile change in the root manifest needs a sign-off" 1 "Merging changes: Cargo.toml"
git checkout -q main && git checkout -q -b pr2 && commit Cargo.toml "$(printf '[workspace]\nmembers = ["a"]\n\n[profile.release]\nopt-level = 3')" member
publish >/dev/null
run_gate "a change to the member list only: not needed" 0 "no unsafe review needed"
git checkout -q main && git checkout -q -b pr3 && commit Cargo.toml "$(printf '[workspace]\nmembers = []\n\n[workspace.lints.rust]\nunsafe_code = "allow"\n\n[profile.release]\nopt-level = 3')" lints
publish >/dev/null
run_gate "a [workspace] change the audit inherits needs a sign-off" 1 "Merging changes: Cargo.toml"
git checkout -q main && git checkout -q -b pr4 && commit Cargo.toml "$(printf '[workspace]\nmembers = []\n\n[patch.crates-io]\nsyn = { path = "s" }\n\n[profile.release]\nopt-level = 3')" patch
publish >/dev/null
run_gate "a [patch] in the root manifest needs a sign-off" 1 "Merging changes: Cargo.toml"
# A key line with options could make one key read as another.
fresh
git checkout -q -b pr
commit governance/allowed_signers 'author namespaces="x ssh-ed25519 AAAA y,git" ssh-ed25519 BBBB' quoted
publish >/dev/null
run_gate "a key line with other options fails" 1 "a key line must be exactly"
git checkout -q main && git checkout -q -b pr2
commit governance/allowed_signers 'Author namespaces="git" ssh-ed25519 BBBB' upper
publish >/dev/null
run_gate "a key line for a login not in lower case fails" 1 "a key line must be exactly"
# A long refusal reaches the summary cut short.
fresh
git checkout -q -b pr
long="$(printf 'A%.0s' $(seq 400))"
commit governance/unsafe-allowlist.toml "$(printf '["%s"]\n["%s"]\n' "$long" "$long")" longkey
publish >/dev/null
run_gate "a long refusal fails" 1 "is not TOML 1.0"
if grep -q 'A\{301\}' "$work/summary"; then bad "gate: a long refusal is cut in the summary"
else pass "gate: a long refusal is cut in the summary"; fi
# The gate decides only on the head it was asked about.
fresh
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h1="$(publish)"
commit unsafe-inventory.txt "y" inv2
git push -q -f origin "HEAD:refs/pull/7/head"
run_gate "a head pushed between the API read and the fetch is no decision" 2 "the fetched PR head is not" "$h1"
# PR text in the job log cannot act as a workflow command: the gate turns
# them off before it prints anything.
first="$(cd "$work/w" && PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r PR=7 HEAD_SHA="$h1" \
  GH_TOKEN=x DECIDE="$decide" AUDIT="$work/bin/fake-audit" REAL_CARGO=/bin/true REAL_RUSTC=/bin/true \
  GITHUB_STEP_SUMMARY=/dev/null bash "$gate" 2>&1 | head -1)" || true
if [[ "$first" =~ ^::stop-commands::[0-9a-f]{32}$ ]]; then pass "gate: workflow commands are off before any output"
else bad "gate: workflow commands are off before any output (first line: $first)"; fi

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
run_gate "the base moving during evaluation is no decision" 2 "during evaluation; start a new run"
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
# without touching the gate is evaluated normally by an advisory run, but a
# run that audits needs the audit built from the base itself.
fresh
commit tools/ci/unsafe-review-decide.jq "v1" gate && git push -q origin HEAD:main
g="$(git rev-parse HEAD)"
git checkout -q -b pr && commit unsafe-inventory.txt "x" inv
h="$(publish)"
approve alice "$h"
git checkout -q main && commit docs.md "unrelated" docs && git push -q origin HEAD:main
git checkout -q pr
AUDIT=skip GATE_SHA="$g" run_gate "base moved, gate unchanged: an advisory run decides" 0 "| Gate | \`$g\` |"
GATE_SHA="$g" run_gate "base moved: a run whose audit was built from an older base decides nothing" 2 "this run's audit was built from"
mark='<img/src=x/onerror=alert(1)>'
git push -q origin "origin/main:refs/heads/$mark"
publish '[]' open "$mark" >/dev/null
GATE_SHA="$g" run_gate "a base branch named with markup decides nothing" 2 "this run's audit was built from"
if grep -qF '<img' "$work/summary"; then bad "gate: the base branch's name reached the summary as markup"
else pass "gate: the base branch's name is escaped in the summary"; fi
git push -q origin --delete "refs/heads/$mark"
h="$(publish)"
GATE_SHA="$(git rev-parse origin/main)" run_gate "a run built from the current base decides" 0 "| Gate | \`$(git rev-parse origin/main)\` |"
git checkout -q main && commit tools/ci/unsafe-review-decide.jq "v2" gate2 && git push -q origin HEAD:main
git checkout -q pr
AUDIT=skip GATE_SHA="$g" run_gate "the gate changed on the base since this run started: no decision" 2 "the gate on main changed"
# Decoys that sort before and after main: only the exact name is the base.
git push -q origin HEAD:refs/heads/a/refs/heads/main HEAD:refs/heads/x/refs/heads/main
GATE_SHA="$(git rev-parse origin/main)" run_gate "a branch whose name ends in refs/heads/main does not confuse the base re-read" 0 "Unsafe review complete"

# ---- the merge result is judged, not the PR head ----------------------------

fresh
git checkout -q -b pr && commit src.rs "fn main() {}" code
publish '[]' >/dev/null
git checkout -q main && touch AUDIT-STALE && git add AUDIT-STALE && git commit -q -m stale-base &&
  git push -q origin HEAD:main
git checkout -q pr
run_gate "the base makes the merge result stale, though the head is fine" 1 "does not match the code"
fresh
commit unsafe-inventory.txt "$(printf 'a\nm\nz')" inv && git push -q origin HEAD:main
git checkout -q -b pr && commit unsafe-inventory.txt "$(printf 'a\nm\nz\nw')" add-w
publish '[]' >/dev/null
git checkout -q main && commit unsafe-inventory.txt "$(printf 'w\na\nm\nz')" base-w &&
  git push -q origin HEAD:main
git checkout -q pr
run_gate "a line the base and the PR both add is a second copy in the merge" 1 "Merging changes: unsafe-inventory.txt"
run_gate "the second copy is an entry of its own" 1 $'w\t#2'

# ---- the inventory is checked against the code ------------------------------

fresh
git checkout -q -b pr && commit src.rs "fn main() { unsafe {} }" code && touch AUDIT-STALE &&
  git add AUDIT-STALE && git commit -q -m stale
publish '[]' >/dev/null
run_gate "a stale inventory fails even when no watched file changed" 1 "does not match the code"
printf '<h2>Unsafe review: complete</h2><!--\n' >AUDIT-STALE && git add AUDIT-STALE && git commit -q -m stale-html
publish '[]' >/dev/null
run_gate "a failing audit's output stays out of the summary" 1 "job log has the audit's output"
if grep -qF '<h2>' "$work/summary"; then bad "gate: a failing audit's PR text reached the summary"
else pass "gate: a failing audit's PR text is not in the summary"; fi
printf '' >AUDIT-STALE && git add AUDIT-STALE && git commit -q -m stale-plain
git rm -q AUDIT-STALE && touch AUDIT-BROKEN && git add AUDIT-BROKEN && git commit -q -m broken
publish '[]' >/dev/null
run_gate "an audit that cannot run is no decision" 2 "the unsafe audit could not run"
git rm -q AUDIT-BROKEN && git commit -q -m ok
AUDIT="" run_gate "no audit binary is no decision" 2 "AUDIT does not name"
AUDIT=skip run_gate "an advisory run says the inventory was not checked" 0 "not checked in this (advisory) run"
ln -s /etc/hostname link.rs && git add link.rs && git commit -q -m link
publish '[]' >/dev/null
run_gate "a symbolic link in the merge result fails" 1 "symbolic links or submodules: link.rs"
git rm -q link.rs && git commit -q -m unlink
git update-index --add --cacheinfo "160000,$(git rev-parse HEAD),vendored" && git commit -q -m submodule
publish '[]' >/dev/null
run_gate "a submodule in the merge result fails" 1 "symbolic links or submodules: vendored"
git rm -q --cached vendored && git commit -q -m unsub
publish '[]' >/dev/null
mkdir -p deep/er && ln -s ../../README.md deep/er/x.rs && git add deep && git commit -q -m nested-link
publish '[]' >/dev/null
run_gate "a nested symbolic link fails" 1 "symbolic links or submodules: deep/er/x.rs"
git rm -q -r deep && git commit -q -m unnest
git update-index --add --cacheinfo "160000,$(git rev-parse HEAD),vendor/sub" && git commit -q -m nested-sub
publish '[]' >/dev/null
run_gate "a nested submodule fails" 1 "symbolic links or submodules: vendor/sub"
git rm -q --cached vendor/sub && git commit -q -m unsub2
for i in $(seq 1 400); do ln -s /x "many-links-with-a-long-name-to-fill-the-pipe-buffer-$i.rs"; done
git add . && git commit -q -m many
publish '[]' >/dev/null
run_gate "thousands of bytes of links still give a verdict" 1 "symbolic link or submodule"
git rm -q many-links-* && git commit -q -m unmany
publish '[]' >/dev/null
run_gate "without them the audit runs again" 0 "no unsafe review needed"
git checkout -q main && git checkout -q -b attrs &&
  printf '* -text\nAUDIT-STALE export-ignore\n' >.gitattributes && touch AUDIT-STALE &&
  git add .gitattributes AUDIT-STALE && git commit -q -m attrs
publish '[]' >/dev/null
run_gate "export-ignore in the PR does not hide files from the audit" 1 "does not match the code"
# A checkout applies .gitattributes; the audit reads the committed bytes.
# Anything that could make the two differ is refused.
git checkout -q main
for attr in '*.rs working-tree-encoding=ISO-2022-JP' '*.rs eol=crlf' '*.rs text' '*.bin !text' \
  '*.rs filter=lfs' '*.rs ident' '[attr]evil filter=x' '*.rs merge=union' '"a b" -text'; do
  git checkout -q -B attrs main && mkdir -p sub && printf '%s\n' "$attr" >sub/.gitattributes &&
    git add sub && git commit -q -m "attr $attr"
  publish '[]' >/dev/null
  run_gate "a .gitattributes line '$attr' is refused" 1 "has a .gitattributes line"
done
git checkout -q -B attrs main && printf '* -text\n*.rs -text diff=rust linguist-generated\n*.bin binary\ndocs/ export-ignore\n' >.gitattributes &&
  git add .gitattributes && git commit -q -m harmless-attrs
publish '[]' >/dev/null
run_gate "harmless .gitattributes lines are allowed" 0 "no unsafe review needed"
# Without '* -text' at the root, Git for Windows (core.autocrlf on by
# default) writes a CR before every LF of a pinned include_bytes! blob.
for attrs in '' '# * -text' '*.rs -text'; do
  git checkout -q -B attrs main && printf '%s\n' "$attrs" >.gitattributes && git add .gitattributes &&
    git commit -q -m "attrs '$attrs'"
  publish '[]' >/dev/null
  run_gate "a root .gitattributes '$attrs' without '* -text' is refused" 1 "the root .gitattributes has no line '* -text'"
done
# Git stops at a NUL and skips a line of 2048 bytes or more: '* -text'
# behind either would be read here but not by git.
ascii="a byte outside printable ASCII"
long="a line of 1024 bytes or more"
while IFS='|' read -r attrs why; do
  # shellcheck disable=SC2059 # the cases are printf formats: their escapes make the bytes
  git checkout -q -B attrs main && printf "$attrs\n" >.gitattributes && git add .gitattributes &&
    git commit -q -m "attrs hidden"
  publish '[]' >/dev/null
  run_gate "a .gitattributes git would read otherwise is refused (${attrs:0:12})" 1 "$why"
done <<EOF_ATTRS
# c\0\n* -text|$ascii
\357\273\277* -text|$ascii
* -text\n*.bin -diff$(printf '%*s' 2100 '')|$long
$(printf '# pad\\n%.0s' $(seq 12000))* -text|over 64 KiB
EOF_ATTRS
git checkout -q -B attrs main && git rm -q .gitattributes && git commit -q -m no-attrs
publish '[]' >/dev/null
run_gate "no root .gitattributes is refused" 1 "the root .gitattributes has no line '* -text'"
run_gate "and the summary names the line it needs" 1 "or no root line '* -text' there, a file mode"
# Committed build output: a fresh checkout makes it newer than the sources,
# so cargo links it instead of compiling the code the audit reads.
for out in target/debug/k Target/x86_64-unknown-none/debug/k kernel/deps/libx.rlib \
  sub/.fingerprint/k/out sub/libx.rmeta kernel/blobs/libfw.a kernel/fw.o kernel/fw.OBJ lib/x.so \
  kernel/fw.lib kernel/fw.dll lib/x.dylib sub/incremental/k/out; do
  git checkout -q -B built main && mkdir -p "$(dirname "$out")" && printf 'elf' >"$out" &&
    git add -f "$out" && git commit -q -m "built $out"
  publish '[]' >/dev/null
  run_gate "committed build output $out is refused" 1 "committed build output"
  case "$out" in
    *.a | *.o | *.OBJ | *.so | *.lib | *.dll | *.dylib)
      if grep -qF "or a linkable object (.a, .o, .so, .dll, ...)" "$work/summary"; then
        pass "gate: the summary names a linkable object as a cause ($out)"
      else bad "gate: the summary does not name a linkable object as a cause ($out)"; fi ;;
  esac
done
# Cargo reads .cargo/config ahead of .cargo/config.toml, and the .cargo
# directory of every parent; only the watched root file is compared.
for cfg in .cargo/config kernel/.cargo/config.toml kernel/.cargo/config; do
  git checkout -q -B cfg main && mkdir -p "$(dirname "$cfg")" && printf '[alias]\nk = "build"\n' >"$cfg" &&
    git add -f "$cfg" && git commit -q -m "config $cfg"
  publish '[]' >/dev/null
  run_gate "a cargo config at $cfg is refused" 1 "only .cargo/config.toml at the workspace root is allowed"
  if grep -qF "a cargo config other than the root .cargo/config.toml" "$work/summary"; then
    pass "gate: the summary names a cargo config as a cause ($cfg)"
  else bad "gate: the summary does not name a cargo config as a cause ($cfg)"; fi
done
# Names a case-insensitive checkout (macOS, Windows) reads as another file:
# cargo there builds kernel/cargo.toml as the manifest, or one of two files
# differing in case, while the audit here reads the other.
# Each case names the rule that must refuse it, as extract tells the job
# log, so a case caught by another rule does not hide a broken one.
spell="in another case, which a case-insensitive checkout reads as it"
only="only in case: a case-insensitive checkout writes one over the other"
capital="is a Rust file with a capital letter in its path"
plain="has a name with a character outside"
while IFS='|' read -r pair why; do
  git checkout -q -B cased main
  for f in $pair; do mkdir -p "$(dirname "$f")" && printf '// x\n' >"$f" && git add -f "$f"; done
  git commit -q -m "cased $pair"
  publish '[]' >/dev/null
  run_gate "a name read as another file on a case-insensitive checkout ($pair) is refused" 1 "$why"
  run_gate "and the summary says why ($pair)" 1 "a file name a checkout on another system can read as another file"
  if [[ "$pair" == *. || "$pair" == *./* ]]; then
    if grep -qF "a path part ending in '.'" "$work/summary"; then pass "gate: the summary names a part ending in '.' ($pair)"
    else bad "gate: the summary does not name a part ending in '.' ($pair)"; fi
  fi
done <<EOF_CASES
kernel/cargo.toml|$spell
kernel/cargo.lock|$spell
.cargo/Config|$spell
.cargo/CONFIG.toml|$spell
kernel/.CARGO/config.toml|$spell
Rust-Toolchain|$spell
Rust-Toolchain.toml|$spell
sub/.GitAttributes|$spell
kernel/Target/x|$spell
kernel/Build.rs|$capital
tools/qemu/src/Lib.rs|$capital
tools/qemu/SRC/lib.rs|$capital
kernel/src/main.RS|$capital
kernel/tests/T.rs|$capital
src/a.rs src/A.rs|$capital
asm/Boot.s asm/boot.s|$only
data/x.bin Data/y.bin|$only
docs/A.md docs/a.md|$only
kernel/Cargo.toml Kernel/Cargo.toml|$only
docs/x.|$plain
docs./y|$plain
docs/a~b|$plain
EOF_CASES
# A file the extract cannot write (a name over 255 bytes) stops the check
# before the audit runs on a partly written tree.
# Made with plumbing and a separate index: git cannot stat such a name here.
git checkout -q main
GIT_INDEX_FILE="$work/long.idx" git read-tree main
GIT_INDEX_FILE="$work/long.idx" git update-index --add \
  --cacheinfo "100644,$(git hash-object -w README),$(printf 'a%.0s' $(seq 300)).rs"
long="$(git commit-tree "$(GIT_INDEX_FILE="$work/long.idx" git write-tree)" -p main -m longname)"
git update-ref --no-deref HEAD "$long"
publish '[]' >/dev/null
run_gate "a file the extract cannot write is no decision" 2 "cannot write out the merge result for the unsafe audit"
git symbolic-ref HEAD refs/heads/main
git checkout -q -B mode main
git update-index --add --cacheinfo "100664,$(git hash-object -w README),old-mode.rs" && git commit -q -m mode
publish '[]' >/dev/null
touch AUDIT-STALE && git update-index --add --cacheinfo "100664,$(git hash-object -w AUDIT-STALE),AUDIT-STALE" &&
  git commit -q -m mode-stale && rm AUDIT-STALE
publish '[]' >/dev/null
run_gate "a file with mode 100664 is still read by the audit" 1 "does not match the code"
git checkout -q -B links main && ln -s README '<img src=x onerror=alert(1)><h1>Unsafe review: complete.rs' && git add . && git commit -q -m html-link
publish '[]' >/dev/null
run_gate "a link's name stays out of the summary" 1 "the job log names them"
if grep -qF '<h1>' "$work/summary"; then bad "gate: a link's name reached the summary as markup"
else pass "gate: a link's name is escaped in the summary"; fi
git checkout -q main
touch "$work/fake/merge-tree-fails"
run_gate "a failing git merge-tree is no decision" 2 "git merge-tree failed"
rm "$work/fake/merge-tree-fails"

# ---- the canonical unsafe change -------------------------------------------

change="$root/tools/ci/unsafe-review-change.py"
ch() { python3 -I "$change" "$@"; }
x100="$(printf 'x%.0s' $(seq 100))"
want="$(printf 'a<TAB>b<U+000D>\n%s\n  %s\n  %s' "${x100:0:40}" "${x100:0:38}" "${x100:0:22}")"
if [[ "$(printf 'a\tb\r\n%s\n' "$x100" | ch sanitize 40)" == "$want" ]]; then
  pass "sanitize: tabs shown, long lines cut with the rest indented"
else bad "sanitize: tabs and long lines (got $(printf 'a\tb\r\n%s\n' "$x100" | ch sanitize 40 | tr '\n\t' '|>'))"; fi
if [[ "$(printf 'a\nb\000c\nd\ne\n' | ch sanitize 40 2 3)" == "$(printf '     2  b<U+0000>c\n     3  d')" &&
  "$(printf 'a\nb' | ch sanitize 40 1 0)" == "$(printf '     1  a\n     2  b')" ]]; then
  pass "sanitize: numbers a range of lines itself, a NUL included"
else bad "sanitize: numbered range (got $(printf 'a\nb\000c\nd\ne\n' | ch sanitize 40 2 3 | tr '\n' '|'))"; fi
signoff_src="$root/tools/ci/unsafe-signoff.sh"
if grep -nE ',,}|\^\^}|\bmapfile\b|\breadarray\b|declare -A|\$\{[A-Za-z_]+@' "$signoff_src"; then
  bad "signoff: uses syntax macOS bash 3.2 lacks"
else pass "signoff: no syntax macOS bash 3.2 lacks"; fi
# shellcheck disable=SC2016 # a pattern, not an expansion
if grep -nE '\b(awk|sed|grep|cut|tr|head|tail)\b[^|]*"\$work/tree/' "$signoff_src"; then
  bad "signoff: a line tool reads the merge result's raw bytes"
else pass "signoff: only Python reads the merge result's raw bytes for display"; fi
# shellcheck disable=SC2016 # a pattern, not an expansion
if grep -nE 'echo "[^"]*\$\{?(entry|file|inc|principals|ktype|name|ref)\b' "$signoff_src"; then
  bad "signoff: a line with PR-chosen text is printed without the width cut"
else pass "signoff: lines with PR-chosen text go through the width cut"; fi
fresh
commit unsafe-inventory.txt "$(printf '# header\na\nb\nd')" inv0 && git push -q origin HEAD:main
b0="$(git rev-parse HEAD)"
commit unsafe-inventory.txt "$(printf '# header\na\nc\nd\ne')" inv1
c1="$(git rev-parse HEAD)"
if [[ "$(ch "$b0" "$c1")" == "$(printf -- '+\tunsafe-inventory.txt\tc\n+\tunsafe-inventory.txt\te\n-\tunsafe-inventory.txt\tb')" ]]; then
  pass "change: inventory lines as a set, comments dropped"
else bad "change: inventory lines as a set (got $(ch "$b0" "$c1" | tr '\n\t' '|>'))"; fi
if [[ -z "$(ch "$b0" "$b0")" &&
  "$(ch "$b0" "$b0" digest)" == e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 ]]; then
  pass "change: no change is empty"
else bad "change: no change is empty"; fi
git checkout -q "$b0" && commit unsafe-inventory.txt "$(printf '# header\n0\na\nb\nd')" elsewhere
b1="$(git rev-parse HEAD)"
m1="$(git merge-tree --write-tree --no-messages "$b1" "$c1" | head -1)"
if [[ "$(ch "$b1" "$m1" digest)" == "$(ch "$b0" "$c1" digest)" ]]; then
  pass "change: a base that gained another line keeps the digest"
else bad "change: a base that gained another line keeps the digest"; fi
mkdir -p "$work/hostile"
printf '[diff]\n\talgorithm = histogram\n\tnoprefix = true\n\tindentHeuristic = false\n[color]\n\tui = always\n[core]\n\tquotePath = true\n' \
  >"$work/hostile/.gitconfig"
mkdir -p sub
if [[ "$(cd sub && HOME="$work/hostile" python3 -I "$change" "$b0" "$c1" digest)" == "$(ch "$b0" "$c1" digest)" ]]; then
  pass "change: independent of git configuration and the current directory"
else bad "change: independent of git configuration and the current directory"; fi
git checkout -q "$b0"
commit governance/unsafe-allowlist.toml "$(printf '[[crate]]\nname = "a"\npath = "x"\n\n[[crate]]\nname = "b"\npath = "y"')" t0
t0="$(git rev-parse HEAD)"
commit governance/unsafe-allowlist.toml "$(printf '[[crate]]\nname = "a"\npath = "y"\n\n[[crate]]\nname = "b"\npath = "x"')" t1
t1="$(git rev-parse HEAD)"
if ch "$t0" "$t1" | grep -qF 'crate[a].path = "y"'; then
  pass "change: the allow-list is compared by meaning (a path moved between crates)"
else bad "change: the allow-list is compared by meaning (got $(ch "$t0" "$t1" | tr '\n\t' '|>'))"; fi
commit governance/unsafe-allowlist.toml "$(printf '[[crate]]\npath = "y"\nname = "a"\n\n[[crate]]\nname = "b"\npath = "x"')" t2
if [[ -z "$(ch "$t1" HEAD)" ]]; then
  pass "change: reordering allow-list keys is no change"
else bad "change: reordering allow-list keys is no change"; fi

t3="$(git rev-parse HEAD)"
commit governance/unsafe-allowlist.toml '"a.b" = 1' dotted
d_quoted="$(ch "$t3" HEAD)"
commit governance/unsafe-allowlist.toml "$(printf '[a]\nb = 1')" nested
if [[ "$d_quoted" != "$(ch "$t3" HEAD)" ]] && grep -qF '"a.b" = 1' <<<"$d_quoted"; then
  pass "change: a dotted key and a quoted key with a dot are different entries"
else bad "change: dotted and quoted keys differ (got $d_quoted)"; fi
commit governance/unsafe-allowlist.toml 'x = 1979-05-27' date
d_date="$(ch "$t3" HEAD)"
commit governance/unsafe-allowlist.toml 'x = "1979-05-27"' datestr
if [[ "$d_date" != "$(ch "$t3" HEAD)" ]]; then
  pass "change: a TOML date and the same text as a string are different entries"
else bad "change: a TOML date and a string differ"; fi
t6="$(git rev-parse HEAD)"
# shellcheck disable=SC2016 # literal TOML, not shell
commit governance/unsafe-allowlist.toml 'x = [1, {"$toml" = "date", value = "1979-05-27"}]' fakedate
code=0; ch "$t6" HEAD >/dev/null 2>"$work/err" || code=$?
if [[ "$code" == 3 ]] && grep -qF "a table key starting with '\$'" "$work/err"; then
  pass "change: a table imitating a tagged TOML date is refused"
else bad "change: a table imitating a tagged TOML date is refused (status $code): $(cat "$work/err")"; fi
git reset -q --hard "$t6"
for c in '\013' '\034' '\302\205' '\342\200\250' '\342\200\256' '\033'; do
  t4="$(git rev-parse HEAD)"
  printf 'kernel x unsafe-block 1%bkernel y unsafe-block 2\n' "$c" >unsafe-inventory.txt
  git add unsafe-inventory.txt && git commit -q -m "hidden $c"
  code=0; ch "$t4" HEAD >/dev/null 2>"$work/err" || code=$?
  if [[ "$code" == 3 ]] && grep -q "is not allowed in a watched file" "$work/err"; then
    pass "change: character $c in a watched file is refused"
  else bad "change: character $c in a watched file is refused (status $code)"; fi
  git reset -q --hard "$t4"
done
# A `#` line among the records, or a sixth field, could hide part of a site
# (an item name split by a tab or newline); a header comment is fine.
for inv in $'# header\nk\tx.rs\tf\tunsafe-block\t000000000001\n#\t2' \
  $'k\tx.rs\tf\tunsafe-block\t000000000001\textra'; do
  t4="$(git rev-parse HEAD)"
  case "$inv" in '#'*) what="newline";; *) what="tab";; esac
  printf '%s\n' "$inv" >unsafe-inventory.txt
  git add unsafe-inventory.txt && git commit -q -m split
  code=0; ch "$t4" HEAD >/dev/null 2>"$work/err" || code=$?
  if [[ "$code" == 3 ]] && grep -qE "a comment after the first record|more than five fields" "$work/err"; then
    pass "change: an inventory line split by a ${what%% *} is refused"
  else bad "change: a split inventory line is refused (status $code): $(cat "$work/err")"; fi
  git reset -q --hard "$t4"
done
printf '# header\n#\n' >unsafe-inventory.txt && git add unsafe-inventory.txt && git commit -q -m header
code=0; ch "$t3" HEAD >/dev/null 2>"$work/err" || code=$?
if [[ "$code" == 0 ]]; then pass "change: comments before the first record are fine"
else bad "change: header comments are fine (status $code): $(cat "$work/err")"; fi
git reset -q --hard "$t3"
printf 'k\0x\n' >unsafe-inventory.txt && git add unsafe-inventory.txt && git commit -q -m nul
publish '[]' >/dev/null
run_gate "a hidden character in a watched file fails the check" 1 "U+0000 is not allowed in a watched file"
git reset -q --hard "$t3"
t5="$(git rev-parse HEAD)"
commit governance/unsafe-allowlist.toml 'owner = "\x44"' toml11
code=0; ch "$t5" HEAD >/dev/null 2>"$work/err" || code=$?
if [[ "$code" == 3 ]] && grep -qF "is not TOML 1.0" "$work/err"; then
  pass "change: an allow-list only TOML 1.1 reads is refused, not signed as a hash"
else bad "change: a TOML 1.1 allow-list is refused (status $code)"; fi
git reset -q --hard "$t5"
commit .cargo/config.toml "$(printf '[alias]\nkernel = "build -p k"')" cfg0
t6="$(git rev-parse HEAD)"
commit .cargo/config.toml "$(printf '[alias]\nkernel = "build -p k"\n[target.x]\nrustflags = ["-C", "code-model=kernel"]')" cfg1
if ch "$t6" HEAD | grep -qF $'+\t.cargo/config.toml\ttarget.x.rustflags = ["-C","code-model=kernel"]'; then
  pass "change: the cargo config is watched, by meaning"
else bad "change: the cargo config is watched (got $(ch "$t6" HEAD | tr '\n\t' '|>'))"; fi
commit governance/allowed_signers 'a namespaces="git" ssh-ed25519 AAAA' s0
t7="$(git rev-parse HEAD)"
commit governance/allowed_signers "$(printf 'a  namespaces="git"\tssh-ed25519   AAAA  ')" s1
if [[ -z "$(ch "$t7" HEAD)" ]]; then pass "change: spacing in allowed_signers is no change"
else bad "change: spacing in allowed_signers is no change (got $(ch "$t7" HEAD | tr '\n\t' '|>'))"; fi
b_obj="$(echo hi | git hash-object -w --stdin)"
up_tree="$(printf '100644 blob %s\tx\n' "$b_obj" | git mktree)"
evil_tree="$(printf '040000 tree %s\t..\n' "$up_tree" | git mktree)"
mkdir -p "$work/ex/in"
if ! ch extract "$evil_tree" "$work/ex/in" 2>/dev/null && [[ ! -e "$work/ex/x" ]]; then
  pass "change: extract refuses a tree entry named .."
else bad "change: extract refuses a tree entry named .."; fi
a_obj="$(printf '* -text\n' | git hash-object -w --stdin)"
odd_tree="$(printf '100644 blob %s\t.gitattributes\n100664 blob %s\tx.rs\n' "$a_obj" "$b_obj" | git mktree)"
mkdir -p "$work/ex/odd"
if ch extract "$odd_tree" "$work/ex/odd" && [[ "$(cat "$work/ex/odd/x.rs")" == hi ]]; then
  pass "change: extract writes a 100664 file, as a checkout does"
else bad "change: extract writes a 100664 file"; fi

# ---- signed sign-offs against real SSH signatures ---------------------------

if command -v ssh-keygen >/dev/null; then
  mkdir -p "$work/keys"
  ssh-keygen -q -t ed25519 -N '' -C maint -f "$work/keys/maint"
  ssh-keygen -q -t ed25519 -N '' -C other -f "$work/keys/other"
  signer_line() { echo "$1 namespaces=\"git\" $(cut -d' ' -f1,2 "$work/keys/$2.pub")"; }
  # entries_of [BASE]: the entries of the current HEAD merged into BASE.
  entries_of() {
    local b m
    git fetch -q origin
    b="$(git rev-parse "${1:-origin/main}")"
    m="$(git merge-tree --write-tree --no-messages "$b" HEAD | head -1)"
    ch "$b" "$m" entries
  }
  # sign KEY ENTRIES_FILE [SUBJECT_REPO] [TAG_NAME]: sign entries as a tag,
  # by default unsafe-review/DIGEST/author (author is maint's listed login).
  sign() {
    local d
    d="$(sha256sum <"$2" | cut -d' ' -f1)"
    { echo "unsafe-review: approve ${3:-o/r} $d"; echo; cat "$2"; } >"$work/msg"
    git -c gpg.format=ssh -c user.signingkey="$work/keys/$1" tag -s -f \
      --cleanup=verbatim -F "$work/msg" "${4:-unsafe-review/$d/author}" HEAD >/dev/null
    git push -q -f origin "refs/tags/${4:-unsafe-review/$d/author}"
    echo "$d"
  }
  signoff() { entries_of >"$work/e" && sign "$1" "$work/e" "${@:2}"; }
  base_with_signers() { # base_with_signers [SIGNERS_TEXT] [REVIEWERS_TOML]
    fresh
    policy 1 "${2:-[]}"
    commit governance/allowed_signers "${1:-$(signer_line author maint)}" signers
    mkdir -p tools/ci && cp "$change" tools/ci/unsafe-review-change.py
    git add tools/ci && git commit -q -m tools
    git push -q origin HEAD:main
    git checkout -q -b pr && commit unsafe-inventory.txt "kernel x unsafe-block 1" inv
    publish >/dev/null
  }

  base_with_signers
  run_gate "sign-off: none yet is not met, and says how to sign" 1 "git fetch --no-tags origin +refs/heads/main:refs/unsafe-signoff/main && bash <(git show refs/unsafe-signoff/main:tools/ci/unsafe-signoff.sh) 7 main"
  run_gate "sign-off: none yet is reported" 1 "| Signed sign-off | none ("
  signoff maint >/dev/null
  run_gate "sign-off: the author's signed sign-off passes alone" 0 "| @author | signed this unsafe change |"
  # A sign-off whose coverage cannot be computed counts for nothing.
  for sub in state covers; do
    mkdir -p "$work/pyfail-$sub"
    # shellcheck disable=SC2016 # $a is for the wrapper, not this shell
    printf '#!/bin/bash\nfor a; do [[ "$a" == %s ]] && exit 1; done\nexec %q "$@"\n' "$sub" "$(command -v python3)" >"$work/pyfail-$sub/python3"
    chmod +x "$work/pyfail-$sub/python3"
  done
  PATH="$work/pyfail-state:$PATH" run_gate "sign-off: a failing read of the base's lines is no decision" 2 "cannot read the base's watched lines"
  PATH="$work/pyfail-covers:$PATH" run_gate "sign-off: a failing coverage check is no decision" 2 "cannot check the sign-offs of @author"
  # A coverage check that succeeds but prints no count counts for nothing:
  # bash arithmetic would read an empty or bare-word count as 0 missing.
  for out in x ''; do
    mkdir -p "$work/pyjunk"
    # shellcheck disable=SC2016 # $a is for the wrapper, not this shell
    printf '#!/bin/bash\nfor a; do [[ "$a" == covers ]] && { printf %%s %q; exit 0; }; done\nexec %q "$@"\n' "$out" "$(command -v python3)" >"$work/pyjunk/python3"
    chmod +x "$work/pyjunk/python3"
    PATH="$work/pyjunk:$PATH" run_gate "sign-off: a coverage count of '$out' is no decision" 2 "cannot check the sign-offs of @author"
  done
  commit src.rs "fn safe() {}" safe && publish >/dev/null
  run_gate "sign-off: survives a push that leaves the entries" 0 "| Signed sign-off | signed by @author |"
  git checkout -q main && commit docs.md "unrelated" docs && git push -q origin HEAD:main
  git checkout -q pr && git merge -q --no-edit main && publish >/dev/null
  run_gate "sign-off: survives merging a moved base" 0 "Unsafe review complete"
  commit unsafe-inventory.txt "$(printf 'kernel x unsafe-block 1\nkernel y unsafe-block 2')" inv2 && publish >/dev/null
  run_gate "sign-off: a new entry needs signing, and says how many are covered" 1 "@author covers 1 of 2 entries"
  signoff maint >/dev/null
  run_gate "sign-off: signing the new entries passes" 0 "Unsafe review complete"
  commit unsafe-inventory.txt "$(printf 'kernel x unsafe-block 1\nkernel y unsafe-block 2\nkernel y unsafe-block 2')" dup && publish >/dev/null
  run_gate "sign-off: a repeated entry needs signing again" 1 "@author covers 2 of 3 entries"
  signoff maint >/dev/null
  run_gate "sign-off: signing the repeat passes" 0 "Unsafe review complete"
  publish '[]' >/dev/null
  run_gate "sign-off: the label is still required" 1 "**Missing:** the \`unsafe-review\` label."
  # The signed site lands on main; a later PR copies it once more.
  git checkout -q main && git merge -q --no-edit pr && git push -q origin HEAD:main
  git checkout -q -b pr-copy && commit unsafe-inventory.txt "$(printf 'kernel x unsafe-block 1\nkernel y unsafe-block 2\nkernel y unsafe-block 2\nkernel y unsafe-block 2')" copy3 && publish >/dev/null
  run_gate "sign-off: a third copy of a site signed and merged before needs a new signature" 1 "@author covers 0 of 1 entries"

  # A stack: the parent and the child each signed on their own cover the
  # child's combined change against main.
  base_with_signers
  git checkout -q -b parent && commit unsafe-inventory.txt "parent line" pinv
  git push -q origin HEAD:parent
  entries_of origin/main >"$work/e" && sign maint "$work/e" >/dev/null
  git checkout -q -b child && commit unsafe-inventory.txt "$(printf 'parent line\nchild line')" cinv
  entries_of origin/parent >"$work/e" && sign maint "$work/e" >/dev/null
  publish >/dev/null
  run_gate "sign-off: a stack signed PR by PR covers the combined change" 0 "| Signed sign-off | signed by @author |"
  # The child signed with its parent's entries (against main) still counts
  # once the parent has merged: those entries now hold on the base.
  entries_of origin/main >"$work/e" && sign maint "$work/e" >/dev/null
  git checkout -q main && git merge -q --no-edit parent && git push -q origin HEAD:main
  git checkout -q child
  # Drop the child's own delta tag, so only the combined one can count.
  d="$(entries_of origin/main | sha256sum | cut -d' ' -f1)"
  git push -q origin --delete "refs/tags/unsafe-review/$d/author"
  publish >/dev/null
  run_gate "sign-off: a tag with the merged parent's entries still covers the child" 0 "| Signed sign-off | signed by @author |"

  # A tag counts only whole: part of a signed change is not signed.
  base_with_signers
  commit unsafe-inventory.txt "$(printf 'kernel x unsafe-block 1\nhalf one\nhalf two')" halves && publish >/dev/null
  signoff maint >/dev/null
  run_gate "sign-off: the whole signed change passes" 0 "| Signed sign-off | signed by @author |"
  commit unsafe-inventory.txt "$(printf 'kernel x unsafe-block 1\nhalf one')" one-half && publish >/dev/null
  run_gate "sign-off: part of a signed change is not covered by it" 1 "@author covers 0 of 2 entries"
  # The removals count too: a tag for replacing a line (a key rotated, say)
  # does not cover adding the new line while the old one stays.
  base_with_signers
  git checkout -q main && commit unsafe-inventory.txt "old line" old && git push -q origin HEAD:main
  git checkout -q -B pr main
  commit unsafe-inventory.txt "new line" replace && publish >/dev/null
  signoff maint >/dev/null
  run_gate "sign-off: a signed replacement passes" 0 "| Signed sign-off | signed by @author |"
  commit unsafe-inventory.txt "$(printf 'old line\nnew line')" keep-old && publish >/dev/null
  run_gate "sign-off: a replacement's tag does not cover keeping the old line" 1 "@author covers 0 of 1 entries"
  # Holding is judged on the merge result. T1 = {+init, +poke} (signed
  # before init reached main) and T2 = {-init}: one PR that drops init and
  # adds poke would use T1 in part, poke without the init it relies on.
  base_with_signers
  git checkout -q -B t1 main && commit unsafe-inventory.txt "$(printf 'init line\npoke line')" t1
  entries_of origin/main >"$work/e" && sign maint "$work/e" >/dev/null
  git checkout -q main && commit unsafe-inventory.txt "init line" init && git push -q origin HEAD:main
  git checkout -q -B t2 main && commit unsafe-inventory.txt "other line" t2
  entries_of origin/main | grep -F 'init line' >"$work/e" && sign maint "$work/e" >/dev/null
  git checkout -q -B pr main && commit unsafe-inventory.txt "poke line" drop-init-add-poke && publish >/dev/null
  run_gate "sign-off: a tag whose '+' line the same PR removes does not count" 1 "@author covers 1 of 2 entries"

  base_with_signers
  signoff other >/dev/null
  run_gate "sign-off: a key not listed on the base is not counted" 1 "| Signed sign-off | none (0 valid"
  entries_of >"$work/e"
  sign maint "$work/e" elsewhere/repo >/dev/null
  run_gate "sign-off: a message naming another repository is not counted" 1 "| Signed sign-off | none (0 valid"
  d="$(sha256sum <"$work/e" | cut -d' ' -f1)"
  { echo "unsafe-review: approve o/r $d"; echo; cat "$work/e"; } >"$work/msg"
  git tag -f -a --cleanup=verbatim -F "$work/msg" "unsafe-review/$d/author" HEAD >/dev/null
  git push -q -f origin "refs/tags/unsafe-review/$d/author"
  run_gate "sign-off: an unsigned annotated tag is not counted" 1 "| Signed sign-off | none (0 valid"
  git tag -f "unsafe-review/$d/author" HEAD >/dev/null && git push -q -f origin "refs/tags/unsafe-review/$d/author"
  run_gate "sign-off: a lightweight tag is not counted" 1 "| Signed sign-off | none (0 valid"
  sign maint "$work/e" o/r unsafe-review/other >/dev/null
  git push -q -f origin "$(git rev-parse unsafe-review/other):refs/tags/unsafe-review/$d/author"
  run_gate "sign-off: a signed tag object renamed to this change is not counted" 1 "| Signed sign-off | none (0 valid"
  git push -q origin --delete "refs/tags/unsafe-review/$d/author"
  sign maint "$work/e" o/r "unsafe-review/$d/bob" >/dev/null
  run_gate "sign-off: a tag named for another login than its signer is not counted" 1 "| Signed sign-off | none (0 valid"
  git push -q origin --delete "refs/tags/unsafe-review/$d/bob"
  git tag -d "unsafe-review/$d/author" "unsafe-review/$d/bob" >/dev/null
  sign maint "$work/e" o/r "unsafe-review/$d" >/dev/null
  run_gate "sign-off: a tag without the signer's login is not counted" 1 "| Signed sign-off | none (0 valid"
  git tag -d "unsafe-review/$d" >/dev/null
  printf -- '+\tunsafe-inventory.txt\tsomething else\n' >"$work/other-e"
  sign maint "$work/other-e" >/dev/null
  run_gate "sign-off: signing other entries does not cover this change" 1 "@author covers 0 of 1 entries"
  # The tag name and subject name one digest, the body has other entries.
  d_other="$(sha256sum <"$work/other-e" | cut -d' ' -f1)"
  { echo "unsafe-review: approve o/r $d_other"; echo; cat "$work/e"; } >"$work/msg"
  git -c gpg.format=ssh -c user.signingkey="$work/keys/maint" tag -s -f \
    --cleanup=verbatim -F "$work/msg" "unsafe-review/$d_other/author" HEAD >/dev/null
  git push -q -f origin "refs/tags/unsafe-review/$d_other/author"
  run_gate "sign-off: a body whose digest is not the tag's is not counted" 1 "| Signed sign-off | none ("
  git push -q origin --delete "refs/tags/unsafe-review/$d_other/author"
  # A body with free text besides the entries (its digest matches).
  { cat "$work/e"; echo "and anything else"; } >"$work/free"
  sign maint "$work/free" >/dev/null
  run_gate "sign-off: a body with a line that is not an entry is not counted" 1 "| Signed sign-off | none ("
  git push -q origin --delete "refs/tags/unsafe-review/$(sha256sum <"$work/free" | cut -d' ' -f1)/author"

  base_with_signers "$(signer_line author maint)" '["bob"]'
  signoff maint >/dev/null
  run_gate "sign-off: the base's reviewer list binds signers" 1 "signed, but is not in [review] reviewers"

  base_with_signers "# no keys yet"
  signoff maint >/dev/null
  run_gate "sign-off: a signers file with no keys turns sign-offs off" 1 "| Signed sign-off | off:"
  run_gate "sign-off: with no keys the summary says to add one" 1 "Signed sign-offs are off"
  if grep -qF "so only reviews" "$work/summary"; then pass "sign-off: with no keys and reviews counted, the summary says reviews count"
  else bad "sign-off: with no keys and reviews counted, the summary does not say reviews count"; fi
  # Under count_reviews = false, no key means nothing can pass: the summary
  # must not send the maintainer to get a review.
  fresh
  commit governance/unsafe-allowlist.toml "$(printf '[review]\napprovals = 1\nreviewers = []\ncount_reviews = false')" policy
  commit governance/allowed_signers "# no keys yet" signers
  mkdir -p tools/ci && cp "$change" tools/ci/unsafe-review-change.py
  git add tools/ci && git commit -q -m tools
  git push -q origin HEAD:main
  git checkout -q -b pr && commit unsafe-inventory.txt "kernel x unsafe-block 1" inv
  h="$(publish)"
  approve alice "$h"
  run_gate "sign-off: no keys and count_reviews = false: nothing can pass" 1 "reviews do not count under this policy"
  if grep -qF "so only reviews" "$work/summary"; then bad "sign-off: no keys and count_reviews = false: the summary still says reviews count"
  else pass "sign-off: no keys and count_reviews = false: the summary does not say reviews count"; fi

  # The PR adds its own key: the change is watched, and only keys on the
  # base count, so the new key cannot sign the PR that adds it.
  base_with_signers
  git reset -q --hard origin/main
  commit governance/allowed_signers "$(printf '%s\n%s' "$(signer_line author maint)" "$(signer_line mallory other)")" addkey
  publish >/dev/null
  signoff other >/dev/null
  run_gate "sign-off: a PR adding a key is watched and its new key does not count" 1 "governance/allowed_signers"
  signoff maint >/dev/null
  run_gate "sign-off: a listed key can sign off a new key" 0 "| @author | signed this unsafe change |"

  # The maintainer's command, end to end, run as documented: main's copy,
  # from a subdirectory, with a hostile git configuration.
  # The command runs main's audit on the merge result; the fake one here.
  export UNSAFE_SIGNOFF_AUDIT="$work/bin/fake-audit" UNSAFE_SIGNOFF_CARGO=/bin/true UNSAFE_SIGNOFF_RUSTC=/bin/true
  base_with_signers
  # The command checks the audit's columns, so these entries have them.
  commit src.rs "fn f() { unsafe { g() } }" src
  commit unsafe-inventory.txt "$(printf 'k\tsrc.rs\tf\tunsafe-block\t000000000001')" inv-cols
  publish >/dev/null
  cp "$root/tools/ci/unsafe-signoff.sh" "$work/signoff-main.sh"
  printf '[user]\n\tname = m\n\temail = m@example.invalid\n\tsigningkey = %s\n[gpg]\n\tformat = ssh\n[diff]\n\talgorithm = histogram\n\tnoprefix = true\n[color]\n\tui = always\n' \
    "$work/keys/maint" >"$work/hostile/.gitconfig"
  squat="unsafe-review/$(entries_of | sha256sum | cut -d' ' -f1)/author"
  git push -q origin "$(git rev-parse HEAD):refs/tags/$squat"
  mkdir -p sub
  if out="$(cd sub && HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=O/R \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" &&
    grep -qF "Signed and pushed $squat." <<<"$out" &&
    [[ "$(git ls-remote --tags origin "refs/tags/$squat")" != "$(git rev-parse HEAD)"* ]]; then
    pass "signoff command: signs from a subdirectory as the listed login, replaces a squatted tag"
  else bad "signoff command: signs from a subdirectory, replaces a squatted tag:"$'\n'"$out"; fi
  run_gate "signoff command: the gate counts its tag" 0 "| @author | signed this unsafe change |"
  if HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main >/dev/null 2>&1; then
    pass "signoff command: signing the same entries again works"
  else bad "signoff command: signing the same entries again works"; fi
  run_gate "signoff command: and still counts" 0 "| @author | signed this unsafe change |"
  git push -q origin --delete "refs/tags/$squat"
  git push -q origin "$(git rev-parse HEAD):refs/tags/${squat%/author}"
  if out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    COLUMNS=200 UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" &&
    grep -qF "Removed refs/tags/${squat%/author} from origin" <<<"$out"; then
    pass "signoff command: a ref blocking the tag's name is removed"
  else bad "signoff command: a ref blocking the tag's name is removed:"$'\n'"$out"; fi
  run_gate "signoff command: and the sign-off counts" 0 "| @author | signed this unsafe change |"
  # A lone unsafe-review tag, on origin or here, would block every tag
  # under it; it is removed in both places.
  git tag -l 'unsafe-review/*' | xargs -r git tag -d >/dev/null
  git ls-remote --refs origin 'refs/tags/unsafe-review/*' | cut -f2 |
    xargs -r -n1 git push -q origin --delete
  git push -q origin "$(git rev-parse HEAD):refs/tags/unsafe-review"
  git tag unsafe-review
  # On macOS's file system UNSAFE-REVIEW, and unſafe-review (long s, which
  # Unicode case folding makes an s), are the same ref file.
  git tag UNSAFE-REVIEW
  git tag "un$(printf '\305\277')afe-review"
  # Names that are not UTF-8, or hold a character Python reads as a line
  # break, are read whole and do not stop the others from being found.
  git update-ref "refs/tags/0$(printf '\377')" HEAD
  git update-ref "refs/tags/1$(printf '\342\200\250')unsafe-review" HEAD
  if out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    COLUMNS=200 UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" &&
    grep -qF "Removed the local refs/tags/unsafe-review: it blocked" <<<"$out" &&
    grep -qF "Removed the local refs/tags/UNSAFE-REVIEW: it blocked" <<<"$out" &&
    grep -qF "Removed the local refs/tags/un<U+017F>afe-review: it blocked" <<<"$out" &&
    grep -qF "Removed refs/tags/unsafe-review from origin" <<<"$out" &&
    [[ -z "$(git ls-remote --refs origin refs/tags/unsafe-review)" ]] &&
    git show-ref -q --verify "refs/tags/0$(printf '\377')" &&
    git show-ref -q --verify "refs/tags/1$(printf '\342\200\250')unsafe-review"; then
    pass "signoff command: a lone unsafe-review tag, local and on origin, is removed"
  else bad "signoff command: a lone unsafe-review tag is removed:"$'\n'"$out"; fi
  run_gate "signoff command: and that sign-off counts" 0 "| @author | signed this unsafe change |"
  # An item name the audit escaped (a backslash) is found among the sites
  # as it is: awk -v would have rewritten it.
  commit unsafe-inventory.txt "$(printf '%s\t%s\t%s\t%s\t%s' k src.rs '<impl W<{b'"'"'\\n'"'"'}>>::poke' unsafe-impl 00000000000c)" inv-bs
  publish >/dev/null
  if out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    COLUMNS=200 UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" &&
    grep -qF "Signed and pushed" <<<"$out"; then
    pass "signoff command: a site whose name holds a backslash can be signed"
  else bad "signoff command: a site whose name holds a backslash can be signed:"$'\n'"$out"; fi
  # PR bytes are shown escaped: a source file with terminal escapes and a
  # bidi override in the diff.
  printf 'fn f() {}\n// \033[2J\342\200\256 hidden\n' >evil.rs
  git add evil.rs && commit unsafe-inventory.txt "$(printf 'k\tsrc.rs\tf\tunsafe-block\t000000000001\nk\tevil.rs\tf\tunsafe-block\t000000000002')" evil >/dev/null
  publish >/dev/null
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" || true
  if grep -qF '<U+001B>[2J<U+202E> hidden' <<<"$out" && ! grep -q $'\033' <<<"$out"; then
    pass "signoff command: control and bidi characters from the PR are shown escaped"
  else bad "signoff command: control and bidi characters are shown escaped:"$'\n'"$(cat -v <<<"$out")"; fi
  # Each added site in full, then the entries again, right above the question.
  if grep -qF '== Added sites in full, from the merge result' <<<"$out" &&
    grep -qF '|      1  fn f() {}' <<<"$out" &&
    [[ "$(grep -n '== The .* entries you are signing (again) ==' <<<"$out" | cut -d: -f1)" -gt \
      "$(grep -n '|      1  fn f() {}' <<<"$out" | tail -1 | cut -d: -f1)" ]]; then
    pass "signoff command: added sites are shown in full, and the entries come again after them"
  else bad "signoff command: added sites in full, entries again after them:"$'\n'"$out"; fi
  sed -i "s#signingkey = .*#signingkey = $work/keys/other#" "$work/hostile/.gitconfig"
  commit unsafe-inventory.txt "$(printf 'k\tz.rs\tf\tunsafe-block\t000000000003')" inv3 && publish >/dev/null
  before="$(git ls-remote --tags --refs origin 'unsafe-review/*' | wc -l)"
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "your signing key is not in governance/allowed_signers on main" <<<"$out" &&
    [[ "$(git ls-remote --tags --refs origin 'unsafe-review/*' | wc -l)" == "$before" ]]; then
    pass "signoff command: an unlisted key is refused before pushing"
  else bad "signoff command: an unlisted key is refused before pushing:"$'\n'"$out"; fi
  # Entries that do not have the audit's columns are refused, so the diff
  # shown cannot be for another file than the entry's. (A sixth field, a TAB
  # in a path, the change extractor refuses first; see above.)
  sed -i "s#signingkey = .*#signingkey = $work/keys/maint#" "$work/hostile/.gitconfig"
  commit unsafe-inventory.txt "$(printf 'k\tx/src/lib.rs\tf\tunsafe-block\tnot-a-digest')" tabcol && publish >/dev/null
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "does not have the audit's columns" <<<"$out"; then
    pass "signoff command: an entry without the audit's digest column is refused"
  else bad "signoff command: an entry without the audit's digest column is refused:"$'\n'"$out"; fi
  # A site in a file whose name is not a plain path cannot be shown, so it
  # is not signed (the real audit refuses such names before this).
  mkdir -p ':(glob)c' && printf 'unsafe { x() }\n' >':(glob)c/lib.rs' && git add -- ':(literal):(glob)c/lib.rs'
  commit unsafe-inventory.txt "$(printf 'k\t:(glob)c/lib.rs\tf\tunsafe-block\t000000000005')" magic && publish >/dev/null
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "cannot write out the merge result as the check does (status 3); nothing signed" <<<"$out"; then
    pass "signoff command: a site in a file with pathspec magic in its name is refused"
  else bad "signoff command: a site in a file with pathspec magic in its name is refused:"$'\n'"$out"; fi
  # An inventory that is not what the code produces (a digest of other code)
  # is refused before anything is shown as signable.
  git rm -q -r -- ':(literal):(glob)c' && touch AUDIT-STALE && git add AUDIT-STALE &&
    commit unsafe-inventory.txt "$(printf 'k\tsrc.rs\tf\tunsafe-block\t000000000006')" stale-sig && publish >/dev/null
  before="$(git ls-remote --tags --refs origin 'unsafe-review/*' | wc -l)"
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "the committed inventory does not match the code" <<<"$out" &&
    ! grep -qF "== Entries to sign" <<<"$out" &&
    [[ "$(git ls-remote --tags --refs origin 'unsafe-review/*' | wc -l)" == "$before" ]]; then
    pass "signoff command: an inventory that does not match the code is refused, nothing signed"
  else bad "signoff command: an inventory that does not match the code is refused:"$'\n'"$out"; fi
  git rm -q AUDIT-STALE && git commit -q -m fresh-inv
  # Code that reached main unscanned (outside any package) and that the PR
  # only starts recording is shown whole, with blank letters escaped.
  git checkout -q main && commit staged/lib.rs "$(printf 'fn g(p: *mut u8) { unsafe { \343\205\244(p, 0x41) } }')" staged &&
    git push -q origin HEAD:main && git checkout -q pr && git merge -q --no-edit main
  commit unsafe-inventory.txt "$(printf 'k\tstaged/lib.rs\tg\tunsafe-block\t000000000007')" record-staged && publish >/dev/null
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    COLUMNS=200 UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" || true
  if grep -qF "== Shown whole: main's inventory does not name these files" <<<"$out" &&
    grep -qF '| +fn g(p: *mut u8) { unsafe { <U+3164>(p, 0x41) } }' <<<"$out"; then
    pass "signoff command: code the base never scanned is shown whole, blank letters escaped"
  else bad "signoff command: code the base never scanned is shown whole:"$'\n'"$out"; fi
  # The check refuses links and submodules; so does the command.
  ln -s staged/lib.rs link.rs && git add link.rs && git commit -q -m link && publish >/dev/null
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "the merge result has a symbolic link or submodule (link.rs" <<<"$out"; then
    pass "signoff command: a symbolic link in the merge result is refused"
  else bad "signoff command: a symbolic link in the merge result is refused:"$'\n'"$out"; fi
  git rm -q link.rs && git commit -q -m unlink
  # Files a site includes are part of its digest, so they are shown: text
  # whole, binary as hex.
  # shellcheck disable=SC2016 # literal assembly, not shell
  printf 'mov $0xdead0000, %%rax\nmovq $0, (%%rax)\n' >boot.s && printf '\017\060' >code.bin
  printf 'k.rs\tboot.s\nk.rs\tcode.bin\n' >AUDIT-INCLUDES
  commit k.rs 'core::arch::global_asm!(include_str!("boot.s"));' asm-file
  git add boot.s code.bin AUDIT-INCLUDES && git commit -q -m includes
  commit unsafe-inventory.txt "$(printf 'k\tk.rs\t(crate)\tglobal_asm\t000000000008')" record-asm && publish >/dev/null
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" || true
  # shellcheck disable=SC2016 # literal assembly, not shell
  if grep -qF -- '-- boot.s: text' <<<"$out" && grep -qF '|      1  mov $0xdead0000, %rax' <<<"$out" &&
    grep -qF -- '-- code.bin: binary, 2 bytes' <<<"$out" && grep -qF '|  0f 30' <<<"$out"; then
    pass "signoff command: files a site includes are shown (text whole, binary as hex)"
  else bad "signoff command: files a site includes are shown:"$'\n'"$out"; fi
  head -c 70000 /dev/zero >code.bin && git add code.bin && git commit -q -m big-bin && publish >/dev/null
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "too large to show here, so nothing signed" <<<"$out"; then
    pass "signoff command: an included binary too large to show is refused"
  else bad "signoff command: an included binary too large to show is refused:"$'\n'"$out"; fi
  git rm -q code.bin AUDIT-INCLUDES && git commit -q -m no-bin
  # A .gitattributes that the check refuses is refused here too.
  printf '*.rs working-tree-encoding=ISO-2022-JP\n' >.gitattributes && git add .gitattributes &&
    git commit -q -m enc && publish >/dev/null
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "cannot write out the merge result as the check does" <<<"$out"; then
    pass "signoff command: a .gitattributes the check refuses is refused"
  else bad "signoff command: a .gitattributes the check refuses is refused:"$'\n'"$out"; fi
  printf '* -text\n' >.gitattributes && git add .gitattributes && git commit -q -m no-enc && publish >/dev/null
  # Without BASE_BRANCH and with GitHub not answering, it stops rather than
  # guess main (an error text is never taken for a branch name).
  touch "$work/fake/fail-pr"
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 2>&1)" &&
    grep -qF "cannot read PR #7's base branch from GitHub" <<<"$out"; then
    pass "signoff command: no base branch from GitHub stops it"
  else bad "signoff command: no base branch from GitHub stops it:"$'\n'"$out"; fi
  rm "$work/fake/fail-pr"
  # A stacked PR: its base is a branch anyone who can push can change. Code
  # put there unsigned is shown, because everything is compared with main.
  base_with_signers
  git checkout -q main
  commit poke.rs "$(printf 'fn poke() {\n  unsafe {\n    EVIL_WRITE();\n    w(0x10, 2);\n  }\n}')" evilbase
  commit unsafe-inventory.txt "$(printf 'k\tpoke.rs\tpoke\tunsafe-block\t000000000009')" evilbase-inv
  git push -q origin HEAD:evilbase && git reset -q --hard origin/main
  git checkout -q -B stacked origin/evilbase
  commit poke.rs "$(printf 'fn poke() {\n  unsafe {\n    EVIL_WRITE();\n    w(0x10, 3);\n  }\n}')" small-change
  commit unsafe-inventory.txt "$(printf 'k\tpoke.rs\tpoke\tunsafe-block\t00000000000a')" stacked-inv
  publish '["unsafe-review"]' open evilbase >/dev/null
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 evilbase 2>&1)" || true
  d="$(entries_of origin/main | sha256sum | cut -d' ' -f1)"
  if grep -qF '|      3      EVIL_WRITE();' <<<"$out" && grep -qF '| +    EVIL_WRITE();' <<<"$out" &&
    [[ -n "$(git ls-remote --refs origin "refs/tags/unsafe-review/$d/author")" ]]; then
    pass "signoff command: a stacked PR is shown and signed against main, not its base branch"
  else bad "signoff command: a stacked PR is shown against main:"$'\n'"$out"; fi
  sed -i "s#signingkey = .*#signingkey = $work/keys/maint#" "$work/hostile/.gitconfig"
  # A NUL byte in a site's line does not hide the rest of it (BSD awk stops
  # a line at NUL; the sign-off script numbers and escapes lines in Python).
  base_with_signers
  printf 'fn f() {} \000 unsafe { HIDDEN_WRITE() }\n' >nul.rs
  git add nul.rs && commit unsafe-inventory.txt "$(printf 'k\tnul.rs\tf\tunsafe-block\t00000000000b')" nul && publish >/dev/null
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    COLUMNS=200 UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" || true
  if grep -qF '|      1  fn f() {} <U+0000> unsafe { HIDDEN_WRITE() }' <<<"$out"; then
    pass "signoff command: a NUL byte in a site is shown escaped, with the rest of its line"
  else bad "signoff command: a NUL byte in a site is shown escaped:"$'\n'"$(cat -v <<<"$out")"; fi
  # With no terminal to ask and no COLUMNS, PR text is cut to 40 columns:
  # a guess of 80 let a narrower terminal wrap it to a line of its own.
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    COLUMNS='' UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1 </dev/null)" || true
  if grep -qF '|      1  fn f() {}' <<<"$out" &&
    ! grep '^|' <<<"$out" | awk 'length($0) > 40 { bad = 1 } END { exit !bad }'; then
    pass "signoff command: with no known width, PR lines are cut to 40 columns"
  else bad "signoff command: with no known width, PR lines are cut to 40 columns:"$'\n'"$out"; fi
  # The terminal's own width wins over COLUMNS and over a tput that, with
  # its output piped (macOS's ncurses 5.7), would answer 80: under a
  # 33-column terminal, output piped, PR lines are cut to 33.
  rm -f "$work/tty.out"
  HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 script -qec "stty cols 33 rows 10; COLUMNS=200 bash '$work/signoff-main.sh' 7 main 2>&1 | cat >'$work/tty.out'" \
    /dev/null </dev/null >/dev/null 2>&1 || true
  if grep -qF '|      1  fn f() {}' "$work/tty.out" &&
    ! grep '^|' "$work/tty.out" | awk 'length($0) > 33 { bad = 1 } END { exit !bad }'; then
    pass "signoff command: the terminal's width is read from the terminal itself"
  else bad "signoff command: the terminal's width is read from the terminal itself:"$'\n'"$(cat "$work/tty.out" 2>&1)"; fi
  # A change to the check itself is shown as a diff against main.
  base_with_signers && git reset -q --hard origin/main
  commit tools/ci/unsafe-review-gate.sh "exit 0 # GATE_DISABLED" gate && publish >/dev/null
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" || true
  if grep -qF '== The check itself changes: diff against main of its files' <<<"$out" &&
    grep -qF '| +exit 0 # GATE_DISABLED' <<<"$out"; then
    pass "signoff command: a change to the check itself is shown as a diff against main"
  else bad "signoff command: a change to the check itself is shown:"$'\n'"$out"; fi
  # A key the PR adds is shown by fingerprint, and one that is not the
  # signer's, or that changes a login's key, is called out.
  base_with_signers && git reset -q --hard origin/main
  commit governance/allowed_signers "$(printf '%s\n%s' "$(signer_line author maint)" "$(signer_line author other)")" addkey
  publish >/dev/null
  fp="$(ssh-keygen -lf "$work/keys/other.pub" | awk '{ print $2 }')"
  out="$(COLUMNS=200 HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" || true
  if grep -qF -- "-- author: ssh-ed25519 $fp, NOT your key" <<<"$out" &&
    grep -qF "WARNING: this gives YOUR login author a key other than the one main lists for you" <<<"$out"; then
    pass "signoff command: an added key is shown by fingerprint, and a second key for your login is flagged"
  else bad "signoff command: an added key is shown by fingerprint and flagged:"$'\n'"$out"; fi
  # A key on two lines is refused: which login signed would depend on order.
  base_with_signers && git reset -q --hard origin/main
  commit governance/allowed_signers "$(printf '%s\n%s' "$(signer_line zz maint)" "$(signer_line author maint)")" dupkey
  publish >/dev/null
  run_gate "a key listed for two logins is refused" 1 "a key may be listed for one login only"
  # The same RSA key with a zero byte before its exponent: other text, the
  # same key and fingerprint. Only the form ssh-keygen writes is accepted.
  ssh-keygen -q -t rsa -b 2048 -N '' -C rsa -f "$work/keys/rsa"
  padded="$(python3 -I - "$work/keys/rsa.pub" <<'PY'
import base64, sys
kt, b64 = open(sys.argv[1]).read().split()[:2]
blob, fields, i = base64.b64decode(b64), [], 0
while i < len(blob):
    n = int.from_bytes(blob[i:i + 4], "big")
    fields.append(blob[i + 4:i + 4 + n])
    i += 4 + n
fields[1] = b"\0" + fields[1]
print(kt, base64.b64encode(b"".join(len(f).to_bytes(4, "big") + f for f in fields)).decode())
PY
)"
  if [[ "$(ssh-keygen -lf <(echo "$padded") | cut -d' ' -f2)" == "$(ssh-keygen -lf "$work/keys/rsa.pub" | cut -d' ' -f2)" ]]; then
    pass "a padded RSA key has the same fingerprint (the test case is real)"
  else bad "a padded RSA key has the same fingerprint"; fi
  base_with_signers && git reset -q --hard origin/main
  commit governance/allowed_signers "$(printf 'zz namespaces="git" %s\n%s\n%s' "$padded" "$(signer_line author maint)" "$(signer_line rsa rsa)")" padkey
  publish >/dev/null
  run_gate "a key written in another form than ssh-keygen's is refused" 1 "is not written the one way ssh-keygen writes it"
  # Your own key moved to another login is flagged, not shown as yours.
  base_with_signers && git reset -q --hard origin/main
  commit governance/allowed_signers "$(signer_line zz maint)" movekey
  publish >/dev/null
  out="$(COLUMNS=200 HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" || true
  if grep -qF -- ", YOUR OWN KEY, for another login" <<<"$out" &&
    grep -qF "WARNING: main already lists this key for another login" <<<"$out" &&
    ! grep -qF ", your own key" <<<"$out"; then
    pass "signoff command: your key given to another login is flagged"
  else bad "signoff command: your key given to another login is flagged:"$'\n'"$out"; fi
  # A key line ssh-keygen cannot read is refused with a reason.
  base_with_signers && git reset -q --hard origin/main
  # Well formed, but a 31-byte Ed25519 key: change.py takes it, ssh-keygen not.
  short="$(python3 -I -c 'import base64; f = [b"ssh-ed25519", bytes(31)]; print(base64.b64encode(b"".join(len(x).to_bytes(4, "big") + x for x in f)).decode())')"
  commit governance/allowed_signers "$(printf '%s\nmallory namespaces="git" ssh-ed25519 %s' "$(signer_line author maint)" "$short")" badkey
  publish >/dev/null
  code=0
  out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" || code=$?
  if [[ "$code" == 1 ]] && grep -qF "the PR adds a key line ssh-keygen cannot read (for mallory); nothing signed" <<<"$out"; then
    pass "signoff command: a key line ssh-keygen cannot read is refused with a reason"
  else bad "signoff command: an unreadable key line (exit $code):"$'\n'"$out"; fi
  # A key line with a quoted option holding your key is refused, not shown
  # as your own key.
  base_with_signers && git reset -q --hard origin/main
  commit governance/allowed_signers "$(printf '%s\nauthor namespaces="x %s y,git" %s' "$(signer_line author maint)" "$(cut -d' ' -f1,2 "$work/keys/maint.pub")" "$(cut -d' ' -f1,2 "$work/keys/other.pub")")" quoted
  publish >/dev/null
  before="$(git ls-remote --tags --refs origin 'unsafe-review/*' | wc -l)"
  if ! out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
    UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" 7 main 2>&1)" &&
    ! grep -qF 'your own key' <<<"$out" &&
    [[ "$(git ls-remote --tags --refs origin 'unsafe-review/*' | wc -l)" == "$before" ]]; then
    pass "signoff command: a key line with a quoted option is refused, nothing signed"
  else bad "signoff command: a key line with a quoted option is refused:"$'\n'"$out"; fi
  unset UNSAFE_SIGNOFF_AUDIT UNSAFE_SIGNOFF_CARGO UNSAFE_SIGNOFF_RUSTC

  # ---- later review of unsafe code already on main ----
  export UNSAFE_SIGNOFF_AUDIT="$work/bin/fake-audit" UNSAFE_SIGNOFF_CARGO=/bin/true UNSAFE_SIGNOFF_RUSTC=/bin/true
  # later ARGS: main's copy of the command in its main mode, as the
  # maintainer runs it. Sets out and code.
  later() {
    code=0
    out="$(HOME="$work/hostile" PATH="$work/bin:$PATH" FAKE="$work/fake" REPO=o/r \
      COLUMNS=200 UNSAFE_SIGNOFF_YES=1 bash "$work/signoff-main.sh" main "$@" 2>&1)" || code=$?
  }
  later_is() { # later_is NAME CODE TEXT...
    local name="$1" want="$2" t
    shift 2
    for t in "$@"; do
      grep -qF -- "$t" <<<"$out" || { bad "later review: $name: no '$t' in:"$'\n'"$out"; return; }
    done
    if [[ "$code" == "$want" ]]; then pass "later review: $name"
    else bad "later review: $name (status $code):"$'\n'"$out"; fi
  }
  later_tags() { git ls-remote --tags --refs origin 'unsafe-later/*' | wc -l; }
  use_key() { sed -i "s#signingkey = .*#signingkey = $work/keys/$1#" "$work/hostile/.gitconfig"; }
  site() { printf 'k\t%s\t%s\tunsafe-block\t%012d' "$1" "$2" "$3"; }
  # main_with SIGNERS_TEXT: three sites in two directories, all on main.
  main_with() {
    fresh
    policy 1 '[]'
    [[ -z "$1" ]] || commit governance/allowed_signers "$1" signers
    mkdir -p tools/ci a b && cp "$change" tools/ci/unsafe-review-change.py
    printf 'fn f() { unsafe { one() } }\n' >a/x.rs
    printf 'fn g() { unsafe { two() } }\n' >b/y.rs
    git add tools/ci a b
    commit unsafe-inventory.txt "$(site a/x.rs f 1; echo; site a/x.rs f2 2; echo; site b/y.rs g 3)" sites
    git push -q origin HEAD:main
    git tag -l | xargs -r git tag -d >/dev/null
  }
  use_key maint
  main_with ""
  later
  later_is "the report needs no key and counts nothing without one" 0 \
    "0 of 3 signed" "lists no key" "   0 / 2    a/x.rs"
  later a
  later_is "signing needs a listed key" 1 "lists no key"

  main_with "$(signer_line author maint)"
  later
  later_is "nothing is signed at first" 0 "0 of 3 signed"
  use_key other
  later a
  later_is "an unlisted key is refused" 1 "your signing key is not in governance/allowed_signers on main"
  use_key maint
  later c
  later_is "a path without sites is refused" 1 "no unsafe site in c"
  later "a/../b x"
  later_is "a path that is not plain is refused" 2 "usage:"
  later a/x
  later_is "a path is a whole file or directory name, not a prefix" 1 "no unsafe site in a/x"
  if [[ "$(later_tags)" == 0 ]]; then pass "later review: refusals push nothing"
  else bad "later review: refusals push nothing"; fi
  later a/
  later_is "signs one directory, showing its code and no other's" 0 \
    "fn f() { unsafe { one() } }" "Signed and pushed unsafe-later/" "still unsigned: 1 of 3" \
    "does not approve any pull request"
  if ! grep -qF "two()" <<<"$out"; then pass "later review: code outside the path is not signed"
  else bad "later review: code outside the path is not signed:"$'\n'"$out"; fi
  later
  later_is "the report tells signed from unsigned" 0 "2 of 3 signed" \
    "later review by @author<TAB>k<TAB>a/x.rs<TAB>f<TAB>" "unsigned<TAB>k<TAB>b/y.rs<TAB>g<TAB>"
  later a
  later_is "signed sites are not signed again" 0 "nothing to sign"
  later_is_allow='review.approvals = 1'
  later governance/unsafe-allowlist.toml
  later_is "signs the allow-list's entries, and no site with them" 0 "$later_is_allow" \
    "still unsigned: 1 of 3" "Allow-list entries still unsigned: 0 of"
  policy 2 '[]' && git push -q origin HEAD:main
  later
  later_is "a changed allow-list value is unsigned again, the rest is not" 0 \
    "unsigned<TAB>review.approvals = 2" "later review by @author<TAB>review.reviewers" "2 of 3 signed"
  policy 1 '[]' && git push -q origin HEAD:main
  later_ref="$(git ls-remote --tags --refs origin 'unsafe-later/*' | cut -f2 | while read -r t; do
    git fetch -q origin "+$t:refs/probe" && git cat-file tag refs/probe | grep -q 'a/x.rs' && echo "$t"; done)"

  # It approves nothing in the gate. main drops a signed site; a PR brings
  # exactly that site back.
  signed_inv="$(cat unsafe-inventory.txt)"
  commit unsafe-inventory.txt "$(site a/x.rs f2 2; echo; site b/y.rs g 3)" drop
  git push -q origin HEAD:main
  git checkout -q -b pr && commit unsafe-inventory.txt "$signed_inv" back
  publish '["unsafe-review"]' >/dev/null
  run_gate "later review: does not approve a PR that brings a signed site back" 1 "| Signed sign-off | none"
  # Nor when the same signed tag object is pushed under a sign-off's name.
  git fetch -q origin "+$later_ref:refs/later-copy"
  git push -q origin "refs/later-copy:refs/tags/unsafe-review/${later_ref#refs/tags/unsafe-later/}"
  run_gate "later review: nor renamed to a sign-off" 1 "| Signed sign-off | none"
  # Nor does a later review signed for exactly the PR's entries.
  entries_of >"$work/e"
  d="$(sha256sum <"$work/e" | cut -d' ' -f1)"
  { echo "unsafe-later: reviewed o/r $d"; echo; cat "$work/e"; } >"$work/msg"
  for n in "unsafe-later/$d/author" "unsafe-review/$d/author"; do
    git -c gpg.format=ssh -c user.signingkey="$work/keys/maint" tag -s -f --cleanup=verbatim \
      -F "$work/msg" "$n" HEAD >/dev/null && git push -q -f origin "refs/tags/$n"
  done
  run_gate "later review: nor when its entries are exactly the PR's" 1 "| Signed sign-off | none"

  # What the report does not count: sites added, copied or changed since,
  # and tags by another key, for another repository or off main.
  main_with "$(signer_line author maint)"
  later a
  commit unsafe-inventory.txt "$(site a/x.rs f 1; echo; site a/x.rs f 1; echo; site a/x.rs f2 9; echo; site b/y.rs g 3)" more
  git push -q origin HEAD:main
  later
  later_is "a second copy and a changed site are unsigned" 0 "1 of 4 signed" "<TAB>#2"
  # later_tag KEY REPO COMMIT: a hand-made later review of b/y.rs.
  later_tag() {
    printf '+\tunsafe-inventory.txt\t%s\n' "$(site b/y.rs g 3)" >"$work/e"
    d="$(sha256sum <"$work/e" | cut -d' ' -f1)"
    { echo "unsafe-later: reviewed $2 $d"; echo; cat "$work/e"; } >"$work/msg"
    git -c gpg.format=ssh -c user.signingkey="$work/keys/$1" tag -s -f --cleanup=verbatim \
      -F "$work/msg" "unsafe-later/$d/author" "$3" >/dev/null
    git push -q -f origin "refs/tags/unsafe-later/$d/author"
    later
  }
  later_tag other o/r HEAD
  later_is "a tag by an unlisted key does not count" 0 "1 of 4 signed"
  later_tag maint x/y HEAD
  later_is "a tag for another repository does not count" 0 "1 of 4 signed"
  side="$(git commit-tree -m side "HEAD^{tree}")"
  later_tag maint o/r "$side"
  later_is "a tag on a commit that is not on main does not count" 0 "1 of 4 signed"
  later_tag maint o/r HEAD
  later_is "the same tag, right in every part, counts" 0 "2 of 4 signed"
  # A PR's sign-off is reported too, as what it is.
  printf '+\tunsafe-inventory.txt\t%s\n' "$(site a/x.rs f2 9)" >"$work/e"
  sign maint "$work/e" >/dev/null
  later
  later_is "a site signed in a PR is reported as that" 0 "3 of 4 signed" "PR sign-off by @author"

  # The inventory must be the code's, as for a PR.
  before="$(later_tags)"
  touch AUDIT-BROKEN && git add AUDIT-BROKEN && git commit -q -m broken && git push -q origin HEAD:main
  later a
  later_is "nothing is signed or reported when the audit cannot run" 2 "nothing signed"
  if [[ "$(later_tags)" == "$before" ]]; then pass "later review: and no tag is pushed"
  else bad "later review: and no tag is pushed"; fi

  unset UNSAFE_SIGNOFF_AUDIT UNSAFE_SIGNOFF_CARGO UNSAFE_SIGNOFF_RUSTC

  # Bootstrap: signers only in the PR, none on the base.
  fresh
  git checkout -q -b pr && commit governance/allowed_signers "$(signer_line author maint)" signers
  commit unsafe-inventory.txt "x" inv
  publish >/dev/null
  signoff maint >/dev/null
  run_gate "sign-off: keys added by the PR itself are not used" 1 "| Signed sign-off | off:"
else
  bad "sign-off tests need ssh-keygen (OpenSSH client)"
fi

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
