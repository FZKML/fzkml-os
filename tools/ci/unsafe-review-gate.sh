#!/usr/bin/env bash
# KOS-008: when a pull request changes the unsafe inventory or the unsafe
# allow-list, require the `unsafe-review` label and approvals at the PR head
# from people other than the author. Run by .github/workflows/unsafe-review.yml.
#
# Environment: GH_TOKEN, REPO (owner/name), PR (number), BASE_SHA, HEAD_SHA.
set -euo pipefail

: "${REPO:?}" "${PR:?}" "${BASE_SHA:?}" "${HEAD_SHA:?}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
watched=(unsafe-inventory.txt governance/unsafe-allowlist.toml)

changed="$(git diff --name-only "$BASE_SHA...$HEAD_SHA" -- "${watched[@]}")"
if [[ -z "$changed" ]]; then
  echo "No change to the unsafe inventory or allow-list; no unsafe review needed."
  echo "Unsafe review: not needed (no change to ${watched[*]})." >> "$summary"
  exit 0
fi

echo "Changed: $changed"
git diff "$BASE_SHA...$HEAD_SHA" -- "${watched[@]}"

# The required count comes from the base branch, so a PR cannot lower it.
# A PR that introduces the allow-list takes the count from its own copy.
allowlist="$(git show "$BASE_SHA:governance/unsafe-allowlist.toml" 2>/dev/null ||
  git show "$HEAD_SHA:governance/unsafe-allowlist.toml")"
required="$(sed -n 's/^approvals *= *\([0-9][0-9]*\).*/\1/p' <<<"$allowlist" | head -1)"
if [[ -z "$required" || "$required" -lt 1 ]]; then
  required=1
fi

author="$(gh api "repos/$REPO/pulls/$PR" --jq .user.login)"
has_label="$(gh api "repos/$REPO/issues/$PR/labels?per_page=100" --jq '[.[].name] | index("unsafe-review") != null')"

# Latest decisive review per reviewer; it counts only if it approves the
# current head and the reviewer is not the author.
approvers="$(gh api "repos/$REPO/pulls/$PR/reviews?per_page=100" --jq "
  [ .[] | select(.state == \"APPROVED\" or .state == \"CHANGES_REQUESTED\" or .state == \"DISMISSED\") ]
  | group_by(.user.login) | map(max_by(.submitted_at))
  | map(select(.state == \"APPROVED\" and .commit_id == \"$HEAD_SHA\" and .user.login != \"$author\"))
  | map(.user.login) | join(\" \")")"
count=0
for _ in $approvers; do count=$((count + 1)); done

ok=1
label_status="present"
if [[ "$has_label" != true ]]; then
  label_status="**missing**"
  ok=0
fi
approval_status="$count: $approvers"
if (( count < required )); then
  approval_status="**$count**"
  ok=0
fi
{
  echo "## Unsafe review"
  echo
  echo "This PR changes: $(tr '\n' ' ' <<<"$changed")"
  echo
  echo "| Requirement | Status |"
  echo "|---|---|"
  echo "| \`unsafe-review\` label | $label_status |"
  echo "| $required approval(s) at \`${HEAD_SHA:0:7}\` from someone other than @$author | $approval_status |"
} | tee -a "$summary"

if [[ "$ok" != 1 ]]; then
  echo
  echo "Unsafe review incomplete: add the unsafe-review label and get $required approval(s) of the current head from a reviewer other than the author (docs/UNSAFE-POLICY.md)."
  exit 1
fi
echo "Unsafe review complete."
