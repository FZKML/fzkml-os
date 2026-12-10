#!/usr/bin/env bash
# KOS-008: when merging a pull request would change the unsafe inventory or
# the unsafe allow-list, require the `unsafe-review` label and approvals of
# the PR head from eligible reviewers other than the author. Run by
# .github/workflows/unsafe-review.yml, from the base commit's copy of this
# script whenever the base has one; tested offline by unsafe-review-test.sh.
#
# Environment: GH_TOKEN, REPO (owner/name), PR (number), HEAD_SHA (the head
# the triggering event was about). Optional: DECIDE (path to the decision
# filter, default: next to this script), GITHUB_STEP_SUMMARY.
#
# Everything about the PR's current state comes from the API at run time,
# not from the event payload, so a re-run or a run for a stale event cannot
# pass on old data. The PR's own files are only read as git data, never run.
# Every unexpected condition fails closed.
set -euo pipefail

: "${REPO:?}" "${PR:?}" "${HEAD_SHA:?}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
decide="${DECIDE:-$here/unsafe-review-decide.jq}"
watched=(unsafe-inventory.txt governance/unsafe-allowlist.toml)
policy_path=governance/unsafe-allowlist.toml
# Most review pages read (100 reviews each) before giving up.
max_pages="${MAX_REVIEW_PAGES:-50}"

fail() {
  echo "unsafe-review: $*" >&2
  printf '## Unsafe review\n\n**Failed closed:** %s\n' "$*" >> "$summary"
  exit 1
}

# 1. The PR as it is now.
pr_json="$(gh api "repos/$REPO/pulls/$PR")" || fail "cannot read PR #$PR"
head="$(jq -r .head.sha <<<"$pr_json")"
base_ref="$(jq -r .base.ref <<<"$pr_json")"
author="$(jq -r .user.login <<<"$pr_json")"
state="$(jq -r .state <<<"$pr_json")"
[[ "$state" == open ]] || fail "PR #$PR is $state"
if [[ "$head" != "$HEAD_SHA" ]]; then
  fail "this run is for ${HEAD_SHA:0:7}, but the PR head is now ${head:0:7}; the run for the new head decides"
fi

# 2. The current base tip and the head, as git data only.
git fetch --quiet --no-tags origin \
  "+refs/heads/$base_ref:refs/unsafe-review/base" \
  "+refs/pull/$PR/head:refs/unsafe-review/head" ||
  fail "cannot fetch $base_ref and the PR head"
base="$(git rev-parse --verify 'refs/unsafe-review/base^{commit}')"
[[ "$(git rev-parse --verify 'refs/unsafe-review/head^{commit}')" == "$head" ]] ||
  fail "the fetched PR head is not ${head:0:7}"

# 3. What merging would change: the base against the merge result. Unlike
#    `git diff base...head`, this is right when the histories have several
#    merge bases. Renames count as a delete plus an add, so moving a watched
#    file in or out of place is a change.
if ! merged="$(git merge-tree --write-tree --no-messages "$base" "$head" | head -1)" ||
  ! git cat-file -e "$merged^{tree}" 2>/dev/null; then
  fail "PR #$PR conflicts with $base_ref (${base:0:7}); merge $base_ref into it so the change can be evaluated"
fi
changed="$(git diff --name-only --no-renames "$base" "$merged" -- "${watched[@]}")"
if [[ -z "$changed" ]]; then
  echo "Merging ${head:0:7} into $base_ref (${base:0:7}) changes neither ${watched[*]}; no unsafe review needed."
  # shellcheck disable=SC2016 # backticks are Markdown
  printf '## Unsafe review\n\nNot needed: merging `%s` into `%s` (`%s`) changes neither %s.\n' \
    "${head:0:7}" "$base_ref" "${base:0:7}" "${watched[*]}" >> "$summary"
  exit 0
fi
echo "Merging changes: $(tr '\n' ' ' <<<"$changed")"
git --no-pager diff --stat "$base" "$merged" -- "${watched[@]}"

# 4. Policy from the base only, so a PR cannot lower it for itself. A base
#    without a policy (the PR that introduces it) gets the built-in floor:
#    one approval from any collaborator other than the author.
required=1
reviewers='[]'
policy_source="built-in default (the base has no $policy_path)"
if policy="$(git show "$base:$policy_path" 2>/dev/null)"; then
  read -r n list < <(python3 -I -c '
import json, sys, tomllib
review = tomllib.loads(sys.stdin.read()).get("review", {})
n, r = review.get("approvals"), review.get("reviewers", [])
ok = isinstance(n, int) and not isinstance(n, bool) and n >= 1 and isinstance(r, list) and all(isinstance(x, str) and x for x in r)
print(n if ok else 0, json.dumps(r if ok else None, separators=(",", ":")))
' <<<"$policy") || fail "cannot parse $policy_path on $base_ref"
  [[ "$n" -ge 1 && "$list" != null ]] || fail "$policy_path on $base_ref has no valid [review] section"
  required="$n"
  reviewers="$list"
  policy_source="$base_ref at ${base:0:7}"
fi

# 5. Every review, page by page.
reviews='[]'
page=1
while :; do
  (( page <= max_pages )) || fail "more than $((max_pages * 100)) reviews; refusing to decide on a partial list"
  batch="$(gh api "repos/$REPO/pulls/$PR/reviews?per_page=100&page=$page")" ||
    fail "cannot read review page $page"
  jq -e 'type == "array"' >/dev/null <<<"$batch" || fail "review page $page is not a list"
  reviews="$(jq -c --argjson b "$batch" '. + $b' <<<"$reviews")"
  (( $(jq length <<<"$batch") == 100 )) || break
  page=$((page + 1))
done

labels="$(jq -c '[.labels[].name]' <<<"$pr_json")"
verdict="$(jq -n -c \
  --arg author "$author" --arg head "$head" \
  --argjson labels "$labels" --argjson reviews "$reviews" \
  --argjson required "$required" --argjson reviewers "$reviewers" \
  '{author: $author, head: $head, labels: $labels, reviews: $reviews,
    required: $required, reviewers: $reviewers}' |
  jq -c -f "$decide")" || fail "cannot evaluate the reviews"

ok="$(jq -r .ok <<<"$verdict")"
count="$(jq '.approvers | length' <<<"$verdict")"
{
  echo "## Unsafe review"
  echo
  echo "Merging \`${head:0:7}\` into \`$base_ref\` (\`${base:0:7}\`) changes: $(tr '\n' ' ' <<<"$changed")"
  echo
  echo "Policy: $policy_source; $(jq length <<<"$reviews") review(s) read."
  echo
  echo "| Requirement | Status |"
  echo "|---|---|"
  if [[ "$(jq -r .label <<<"$verdict")" == true ]]; then
    echo "| \`unsafe-review\` label | present |"
  else
    echo "| \`unsafe-review\` label | **missing** |"
  fi
  echo "| $required approval(s) of \`${head:0:7}\` from eligible reviewers other than @$author | $(
    if (( count >= required )); then echo "$count: $(jq -r '.approvers | join(", ")' <<<"$verdict")"
    else echo "**$count**"; fi) |"
  jq -r '.ignored[] | "| not counted: @\(.login) | \(.why) |"' <<<"$verdict"
} | tee -a "$summary"

if [[ "$ok" != true ]]; then
  echo
  echo "Unsafe review incomplete: add the unsafe-review label and get $required approval(s) of the current head from eligible reviewers other than the author (docs/UNSAFE-POLICY.md)."
  exit 1
fi
echo "Unsafe review complete."
