#!/usr/bin/env bash
# KOS-008: when merging a pull request would change the unsafe inventory or
# the unsafe allow-list, require the `unsafe-review` label and approvals of
# the PR head from eligible reviewers other than the author. Run by the
# trusted workflow .github/workflows/unsafe-review.yml (pull_request_target:
# the workflow and this script come from the base branch) and by the advisory
# workflow unsafe-review-advisory.yml. Tested offline by unsafe-review-test.sh.
#
# Environment: GH_TOKEN, REPO (owner/name), PR (number), HEAD_SHA (the head
# the triggering event was about). Optional: GATE_SHA (the commit this script
# was taken from; when set, the base tip evaluated must carry the same gate),
# DECIDE (decision filter; default next to this script), MAX_REVIEW_PAGES
# (default 50, i.e. 5000 reviews), GITHUB_STEP_SUMMARY.
#
# Exit status: 0 review complete or not needed; 1 a requirement is not met
# (label, approvals, or the PR does not merge cleanly); 2 no decision could
# be made: an API or git error, malformed data, or a PR, head or base that
# changed under the run. Everything about the PR comes from the API and git
# at run time, never from the event payload, and the PR's files are only
# read as git data, never executed.
set -euo pipefail

: "${REPO:?}" "${PR:?}" "${HEAD_SHA:?}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
decide="${DECIDE:-$here/unsafe-review-decide.jq}"
watched=(unsafe-inventory.txt governance/unsafe-allowlist.toml)
policy_path=governance/unsafe-allowlist.toml
# The files that make up the gate; a base whose copy differs from GATE_SHA's
# would be judged by rules other than its own.
gate_files=(tools/ci/unsafe-review-gate.sh tools/ci/unsafe-review-decide.jq
  .github/workflows/unsafe-review.yml)
max_pages="${MAX_REVIEW_PAGES:-50}"
sha_re='^[0-9a-f]{40}$'

# Undecided: infrastructure, malformed data or a moving target. Exit 2.
undecided() {
  echo "unsafe-review: NO DECISION: $*" >&2
  printf '## Unsafe review: no decision\n\n**No decision (exit 2):** %s\n\nThis is not a review verdict. Re-run the job once the cause is fixed.\n' "$*" >> "$summary"
  exit 2
}
# A requirement that no review can satisfy. Exit 1.
unmet() {
  echo "unsafe-review: NOT MET: $*" >&2
  printf '## Unsafe review: not met\n\n**Not met:** %s\n' "$*" >> "$summary"
  exit 1
}

read_pr() {
  local j
  j="$(gh api "repos/$REPO/pulls/$PR")" || undecided "cannot read PR #$PR from the API"
  jq -e '(.head.sha | type == "string") and (.base.ref | type == "string") and
         (.user.login | type == "string") and (.state | type == "string") and
         (.labels | type == "array")' >/dev/null 2>&1 <<<"$j" ||
    undecided "the API returned malformed data for PR #$PR"
  printf '%s' "$j"
}

# 1. The PR as it is now.
pr_json="$(read_pr)"
head="$(jq -r .head.sha <<<"$pr_json")"
base_ref="$(jq -r .base.ref <<<"$pr_json")"
author="$(jq -r .user.login <<<"$pr_json")"
state="$(jq -r .state <<<"$pr_json")"
[[ "$head" =~ $sha_re ]] || undecided "PR #$PR head '$head' is not a commit id"
[[ "$state" == open ]] || undecided "PR #$PR is $state"
[[ "$head" == "$HEAD_SHA" ]] ||
  undecided "this run is for ${HEAD_SHA:0:12}, but the PR head is now ${head:0:12}; the run for the new head decides"

# 2. One snapshot: the base tip and the head, fetched once as git data. The
#    policy, the merge result and the gate's own version all come from it.
git fetch --quiet --no-tags origin \
  "+refs/heads/$base_ref:refs/unsafe-review/base" \
  "+refs/pull/$PR/head:refs/unsafe-review/head" ||
  undecided "cannot fetch $base_ref and the head of PR #$PR"
base="$(git rev-parse --verify 'refs/unsafe-review/base^{commit}')"
[[ "$(git rev-parse --verify 'refs/unsafe-review/head^{commit}')" == "$head" ]] ||
  undecided "the fetched PR head is not ${head:0:12}"
if [[ -n "${GATE_SHA:-}" && "$GATE_SHA" != "$base" ]]; then
  git cat-file -e "$GATE_SHA^{commit}" 2>/dev/null || undecided "gate commit ${GATE_SHA:0:12} is not available"
  git diff --quiet "$GATE_SHA" "$base" -- "${gate_files[@]}" ||
    undecided "the gate on $base_ref changed between ${GATE_SHA:0:12} (this run) and ${base:0:12} (the base now); start a new run (push, or remove and re-add the label)"
fi

# 3. What merging would change: the base against the merge result, which is
#    right when the histories have several merge bases. Renames count as a
#    delete plus an add.
merged=""
if ! merged="$(git merge-tree --write-tree --no-messages "$base" "$head" | head -1)" ||
  ! git cat-file -e "$merged^{tree}" 2>/dev/null; then
  unmet "PR #$PR conflicts with $base_ref at ${base:0:12}; merge $base_ref into it so the change can be evaluated"
fi
changed="$(git diff --name-only --no-renames "$base" "$merged" -- "${watched[@]}")"

evaluated() {
  echo "| Evaluated | |"
  echo "|---|---|"
  echo "| PR | #$PR by @$author |"
  echo "| Head | \`$head\` |"
  echo "| Base | \`$base_ref\` at \`$base\` |"
  echo "| Merge result tree | \`$merged\` |"
  if [[ -n "${GATE_SHA:-}" ]]; then echo "| Gate | \`$GATE_SHA\` |"
  else echo "| Gate | this checkout |"; fi
}

if [[ -z "$changed" ]]; then
  echo "Merging ${head:0:12} into $base_ref (${base:0:12}) changes neither ${watched[*]}; no unsafe review needed."
  { echo "## Unsafe review: not needed"; echo
    echo "Merging changes neither ${watched[*]}."; echo; evaluated; } >> "$summary"
  exit 0
fi
echo "Merging changes: $(tr '\n' ' ' <<<"$changed")"

# 4. Policy from the same base snapshot, so a PR cannot lower it for itself.
#    A base without a policy (the PR that introduces it) gets the built-in
#    floor: one approval from any collaborator other than the author.
required=1
reviewers='[]'
policy_source="built-in default (the base has no $policy_path)"
if policy="$(git show "$base:$policy_path" 2>/dev/null)"; then
  read -r n list < <(python3 -I -c '
import json, sys, tomllib
try:
    review = tomllib.loads(sys.stdin.read()).get("review", {})
except tomllib.TOMLDecodeError:
    review = {}
n, r = review.get("approvals"), review.get("reviewers", [])
ok = isinstance(n, int) and not isinstance(n, bool) and n >= 1 and isinstance(r, list) and all(isinstance(x, str) and x for x in r)
print(n if ok else 0, json.dumps(r if ok else None, separators=(",", ":")))
' <<<"$policy") || undecided "cannot parse $policy_path on $base_ref"
  [[ "$n" -ge 1 && "$list" != null ]] || undecided "$policy_path on $base_ref has no valid [review] section"
  required="$n"
  reviewers="$list"
  policy_source="$base_ref at ${base:0:12}"
fi

# 5. Every review. Pages follow the API's Link header, so exactly
#    max_pages full pages is complete and one review more is an overflow.
# Pages go to a file, never onto a command line: 5000 reviews exceed the
# kernel's argument size limit.
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
: >"$tmp/pages"
page=1
while :; do
  resp="$(gh api -i "repos/$REPO/pulls/$PR/reviews?per_page=100&page=$page")" ||
    undecided "cannot read review page $page"
  resp="${resp//$'\r'/}"
  headers="${resp%%$'\n\n'*}"
  body="${resp#*$'\n\n'}"
  [[ "$headers" != "$resp" ]] || undecided "review page $page has no HTTP headers"
  [[ "$(head -1 <<<"$headers")" =~ ^HTTP/[0-9.]+\ 200 ]] ||
    undecided "review page $page: $(head -1 <<<"$headers")"
  jq -e 'type == "array" and all(.[]; type == "object")' >/dev/null 2>&1 <<<"$body" ||
    undecided "review page $page is not a list of reviews"
  jq -c . <<<"$body" >>"$tmp/pages"
  grep -qiE '^link:.*rel="next"' <<<"$headers" || break
  (( page < max_pages )) ||
    undecided "more than $((max_pages * 100)) reviews; refusing to decide on a partial list"
  page=$((page + 1))
done

jq -s -c 'add // []' "$tmp/pages" >"$tmp/reviews" || undecided "cannot collect the reviews"
labels="$(jq -c '[.labels[].name]' <<<"$pr_json")"
verdict="$(jq -n -c \
  --arg author "$author" --arg head "$head" \
  --argjson labels "$labels" --slurpfile reviews "$tmp/reviews" \
  --argjson required "$required" --argjson reviewers "$reviewers" \
  '{author: $author, head: $head, labels: $labels, reviews: $reviews[0],
    required: $required, reviewers: $reviewers}' |
  jq -c -f "$decide")" || undecided "cannot evaluate the reviews"

# 6. The PR and the base must still be what was evaluated.
now_json="$(read_pr)"
[[ "$(jq -r .head.sha <<<"$now_json")" == "$head" && "$(jq -r .base.ref <<<"$now_json")" == "$base_ref" ]] ||
  undecided "PR #$PR changed head or base during evaluation; the run for the new state decides"
now_base="$(git ls-remote origin "refs/heads/$base_ref" | cut -f1)" || undecided "cannot re-read $base_ref"
[[ "$now_base" == "$base" ]] ||
  undecided "$base_ref moved from ${base:0:12} to ${now_base:0:12} during evaluation; re-run this job"

ok="$(jq -r .ok <<<"$verdict")"
count="$(jq '.approvers | length' <<<"$verdict")"
label="$(jq -r .label <<<"$verdict")"
missing=()
[[ "$label" == true ]] || missing+=("the \`unsafe-review\` label")
(( count >= required )) ||
  missing+=("$((required - count)) more approval(s) of \`${head:0:12}\` from eligible reviewers other than @$author")
joined() { local IFS=';'; printf '%s' "${missing[*]}" | sed 's/;/; /g'; }
{
  if [[ "$ok" == true ]]; then echo "## Unsafe review: complete"
  else echo "## Unsafe review: not met"; fi
  echo
  echo "Merging changes: $(tr '\n' ' ' <<<"$changed")"
  echo
  if (( ${#missing[@]} )); then
    echo "**Missing:** $(joined)."
    echo
  fi
  evaluated
  if [[ "$reviewers" == '[]' ]]; then
    echo "| Policy | $policy_source: $required approval(s) |"
  else
    echo "| Policy | $policy_source: $required approval(s) from $(jq -r 'join(", ")' <<<"$reviewers") |"
  fi
  echo "| Reviews read | $(jq length "$tmp/reviews") on $page page(s) |"
  if [[ "$label" == true ]]; then echo "| Label | present |"; else echo "| Label | **missing** |"; fi
  echo
  echo "| Counted approvals of \`${head:0:12}\` | |"
  echo "|---|---|"
  jq -r '.approvers[] | "| @\(.) | approved the head |"' <<<"$verdict"
  (( count )) || echo "| (none) | |"
  if [[ "$(jq '.ignored | length' <<<"$verdict")" != 0 ]]; then
    echo
    echo "| Not counted | Why |"
    echo "|---|---|"
    jq -r '.ignored[] | "| \(if .login then "@" + .login else "(deleted account)" end) | \(.why) |"' <<<"$verdict"
  fi
} | tee -a "$summary"

if [[ "$ok" != true ]]; then
  echo
  echo "Unsafe review not met: $(joined) (docs/UNSAFE-POLICY.md)."
  exit 1
fi
echo "Unsafe review complete."
