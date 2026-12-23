#!/usr/bin/env bash
# KOS-008: when merging a pull request would change unsafe code, the unsafe
# allow-list, the list of sign-off keys, the toolchain, the cargo config, or
# this check's own files and the packages the audit is built from, require
# the `unsafe-review` label and enough approvals: maintainers' SSH-signed
# sign-offs covering the PR's unsafe change, plus, only when the base policy
# has count_reviews = true, reviews of the PR head from eligible reviewers
# other than the author (docs/UNSAFE-POLICY.md). Run by the trusted workflow
# .github/workflows/unsafe-review.yml (pull_request_target: the workflow, this
# script and the unsafe audit come from the base branch) and by the advisory
# workflow unsafe-review-advisory.yml. Tested offline by unsafe-review-test.sh.
#
# Environment: GH_TOKEN, REPO (owner/name), PR (number), HEAD_SHA (the head
# the triggering event was about), AUDIT (a fzkml-unsafe-audit binary built
# from the base branch, or `skip` in the advisory run only), REAL_CARGO and
# REAL_RUSTC (the toolchain binaries themselves, not rustup proxies; unused
# with AUDIT=skip). Optional: GATE_SHA (the commit this script was taken from;
# when set, the base tip evaluated must carry the same gate), DECIDE (decision
# filter; default next to this script), MAX_REVIEW_PAGES (default 50, i.e.
# 5000 reviews), GITHUB_STEP_SUMMARY.
#
# Exit status: 0 review complete or not needed; 1 a requirement is not met
# (label, approvals, an inventory that does not match the code, or a PR that
# does not merge cleanly); 2 no decision could be made: an API, git or tool
# error, malformed data, or a PR, head or base that changed under the run.
# Everything about the PR comes from the API and git at run time, never from
# the event payload. The PR's files are only data: read from git objects, and
# scanned by the base's audit with a toolchain that ignores the PR's cargo and
# rustup configuration.
set -euo pipefail
# The job log shows text from the PR (the audit's output, refusals, file
# names). A line of it that starts with `::` would be read by the runner
# as a workflow command (masks, annotations). This gate issues none, so it
# turns them off for the rest of the step, with a token nobody can guess.
echo "::stop-commands::$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"

: "${REPO:?}" "${PR:?}" "${HEAD_SHA:?}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
decide="${DECIDE:-$here/unsafe-review-decide.jq}"
change="$here/unsafe-review-change.py"
policy_path=governance/unsafe-allowlist.toml
signers_path=governance/allowed_signers
# The files that make up the gate; a base whose copy differs from GATE_SHA's
# would be judged by rules other than its own.
gate_files=(tools/ci/unsafe-review-gate.sh tools/ci/unsafe-review-decide.jq
  tools/ci/unsafe-review-change.py .github/workflows/unsafe-review.yml)
login_re='^[A-Za-z0-9]([A-Za-z0-9-]{0,38})$'
max_pages="${MAX_REVIEW_PAGES:-50}"
sha_re='^[0-9a-f]{40}$'
digest_re='^[0-9a-f]{64}$'

# Undecided: infrastructure, malformed data or a moving target. Exit 2.
undecided() {
  echo "unsafe-review: NO DECISION: $*" >&2
  printf '## Unsafe review: no decision\n\n**No decision (exit 2):** %s\n\nThis is not a review verdict. Re-run the job once the cause is fixed.\n' "$*" >> "$summary"
  exit 2
}
# Text from the PR or a branch name, for the rendered summary: anything but
# letters, digits and . _ / - becomes ?, so it cannot add markup.
md_safe() { local LC_ALL=C; printf '%s' "${1//[^A-Za-z0-9._\/-]/?}"; }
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

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# 1. The PR as it is now.
pr_json="$(read_pr)"
head="$(jq -r .head.sha <<<"$pr_json")"
base_ref="$(jq -r .base.ref <<<"$pr_json")"
# The branch name as messages and the summary show it (any branch name
# someone can push is possible here, so no markup gets through).
base_name="$(md_safe "$base_ref")"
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
  undecided "cannot fetch $base_name and the head of PR #$PR"
base="$(git rev-parse --verify 'refs/unsafe-review/base^{commit}')" ||
  undecided "the fetched $base_name is not a commit"
fetched_head="$(git rev-parse --verify 'refs/unsafe-review/head^{commit}')" ||
  undecided "the fetched head of PR #$PR is not a commit"
[[ "$fetched_head" == "$head" ]] || undecided "the fetched PR head is not ${head:0:12}"
if [[ -n "${GATE_SHA:-}" && "$GATE_SHA" != "$base" && "${AUDIT:-}" != skip ]]; then
  # The audit binary was built from GATE_SHA (a re-run keeps the commit of
  # its first run). Judging today's base with an older audit could miss what
  # the base's own audit catches, so only the base's own build decides.
  undecided "this run's audit was built from ${GATE_SHA:0:12}, but $base_name is now at ${base:0:12}; start a new run (push, or remove and re-add the label)"
fi
if [[ -n "${GATE_SHA:-}" && "$GATE_SHA" != "$base" ]]; then
  git cat-file -e "$GATE_SHA^{commit}" 2>/dev/null || undecided "gate commit ${GATE_SHA:0:12} is not available"
  git diff --quiet "$GATE_SHA" "$base" -- "${gate_files[@]}" ||
    undecided "the gate on $base_name changed between ${GATE_SHA:0:12} (this run) and ${base:0:12} (the base now); start a new run (push, or remove and re-add the label)"
fi

# 3. What merging would produce: the merge of the base tip and the head,
#    right when the histories have several merge bases. merge-tree exits 1
#    on conflicts and with another status on errors.
mt_code=0
mt_out="$(git merge-tree --write-tree --no-messages "$base" "$head")" || mt_code=$?
case "$mt_code" in
  0) merged="${mt_out%%$'\n'*}" ;;
  1) unmet "PR #$PR conflicts with $base_name at ${base:0:12}; merge $base_name into it so the change can be evaluated" ;;
  *) undecided "git merge-tree failed (status $mt_code)" ;;
esac
git cat-file -e "$merged^{tree}" 2>/dev/null || undecided "merge-tree did not produce a tree"

# The audit reads the merge result as regular files only. A symbolic link or
# submodule could put code where it cannot look, so neither is allowed.
git ls-tree -r -z --full-tree "$merged" >"$tmp/tree-list" || undecided "cannot list the merge result"
special="$(tr '\0' '\n' <"$tmp/tree-list" |
  awk -F'\t' '/^(120000|160000) / { if (n++ < 5) printf "%s ", $2 }' |
  LC_ALL=C tr -cd '[:print:]')" || undecided "cannot list the merge result"
if [[ -n "$special" ]]; then
  # The names are the PR's text: the job log gets them, the summary does not.
  echo "unsafe-review: symbolic links or submodules: $special" >&2
  unmet "the merge result has a symbolic link or submodule, which the unsafe audit cannot follow ($(md_safe "$special")); the job log names them"
fi

evaluated() {
  echo "| Evaluated | |"
  echo "|---|---|"
  echo "| PR | #$PR by @$author |"
  echo "| Head | \`$head\` |"
  echo "| Base | \`$base_name\` at \`$base\` |"
  echo "| Merge result tree | \`$merged\` |"
  if [[ -n "${GATE_SHA:-}" ]]; then echo "| Gate | \`$GATE_SHA\` |"
  else echo "| Gate | this checkout |"; fi
  echo "| Inventory | $audit_status |"
}

# 3a. The committed inventory must be what the code produces, checked here
#     and not only by the PR's own workflows, which the PR can change. The
#     base's audit scans the merge result, written from git objects (no
#     attributes, no symbolic links). Cargo runs only as `cargo metadata`,
#     offline, as the toolchain binary itself (no rustup proxy, so the PR's
#     rust-toolchain.toml is not read), with RUSTC and both rustc wrappers
#     set in the environment, which wins over the PR's .cargo/config.toml,
#     and without the token in its environment.
audit_status=""
if [[ "${AUDIT:-}" == skip ]]; then
  audit_status="not checked in this (advisory) run"
else
  [[ -n "${AUDIT:-}" && -x "$AUDIT" ]] || undecided "AUDIT does not name the base's fzkml-unsafe-audit binary"
  [[ -x "${REAL_CARGO:-}" && -x "${REAL_RUSTC:-}" ]] ||
    undecided "REAL_CARGO and REAL_RUSTC must name the toolchain's cargo and rustc binaries"
  mkdir "$tmp/tree" "$tmp/home" "$tmp/cargo-home"
  ex_code=0
  python3 -I "$change" extract "$merged" "$tmp/tree" || ex_code=$?
  case "$ex_code" in
    0) ;;
    3) unmet "the merge result has a .gitattributes line (text, eol, working-tree-encoding, filter, ident, merge) or no root line '* -text' there, a file mode that can make a checkout differ from the committed files, committed build output (target/, .fingerprint, incremental, compiled crates) or a linkable object (.a, .o, .so, .dll, ...) cargo would use instead of the code, a cargo config other than the root .cargo/config.toml (also a legacy .cargo/config, which cargo reads first), or a file name a checkout on another system can read as another file (two names that differ only in case, Cargo.toml or build.rs in another case, a Rust file with a capital letter in its path, a character outside [A-Za-z0-9._/-], a path part ending in '.'), so the audit would not read the code that is built; the job log names it" ;;
    *) undecided "cannot write out the merge result for the unsafe audit" ;;
  esac
  printf '#!/bin/sh\nexec "$@"\n' >"$tmp/passthrough"
  chmod +x "$tmp/passthrough"
  audit_code=0
  audit_out="$(cd "$tmp/tree" && timeout 600 env -i PATH=/usr/bin:/bin \
    HOME="$tmp/home" CARGO_HOME="$tmp/cargo-home" CARGO="$REAL_CARGO" \
    RUSTC="$REAL_RUSTC" RUSTC_WRAPPER="$tmp/passthrough" \
    RUSTC_WORKSPACE_WRAPPER="$tmp/passthrough" CARGO_NET_OFFLINE=true \
    CARGO_TERM_COLOR=never "$AUDIT" check 2>&1)" || audit_code=$?
  case "$audit_code" in
    0) audit_status="matches the code (base's audit on the merge result)" ;;
    # The audit's output quotes the PR's own text (inventory lines), so it
    # goes to the job log only, never into the rendered summary.
    1) printf '%s\n' "$audit_out" >&2
       unmet "the unsafe audit of the merge result fails: the committed unsafe-inventory.txt does not match the code, or the unsafe policy is violated. Run \`cargo run -p fzkml-unsafe-audit -- write\` and commit the result; the job log has the audit's output" ;;
    *) printf '%s\n' "$audit_out" >&2
       undecided "the unsafe audit could not run on the merge result (status $audit_code); the job log has its output" ;;
  esac
fi

# 3b. The unsafe change: entries a sign-off must cover.
ch_code=0
python3 -I "$change" "$base" "$merged" entries >"$tmp/entries" 2>"$tmp/entries.err" || ch_code=$?
case "$ch_code" in
  0) ;;
  3)
    # The reason can quote TOML keys from the PR: the job log gets it whole,
    # the summary only plain characters.
    cat "$tmp/entries.err" >&2
    unmet "$(LC_ALL=C tr -c 'A-Za-z0-9 ._:,()/-' '?' <"$tmp/entries.err" | cut -c1-300) (the job log has it in full)" ;;
  *) undecided "cannot compute the unsafe change" ;;
esac
digest="$(python3 -I "$change" "$base" "$merged" digest)" || undecided "cannot compute the unsafe change"
[[ "$digest" =~ $digest_re ]] || undecided "the unsafe change digest '$digest' is malformed"
changed="$(cut -f2 "$tmp/entries" | sort -u)"

if [[ ! -s "$tmp/entries" ]]; then
  echo "Merging ${head:0:12} into $base_name (${base:0:12}) changes no unsafe site, allow-list entry, sign-off key, toolchain or cargo config line, file of the check itself or package it is built from; no unsafe review needed."
  { echo "## Unsafe review: not needed"; echo
    echo "Merging changes no unsafe site, allow-list entry, sign-off key, toolchain or cargo config line, file of the check itself or package it is built from."; echo; evaluated; } >> "$summary"
  exit 0
fi
echo "Merging changes: $(while IFS= read -r c; do printf '%s ' "$(md_safe "$c")"; done <<<"$changed")"

# 4. Policy from the same base snapshot, so a PR cannot lower it for itself.
#    A base without a policy (the PR that introduces it) gets the built-in
#    floor: one approval from any collaborator other than the author.
required=1
reviewers='[]'
count_reviews=true
policy_source="built-in default (the base has no $policy_path)"
if policy="$(git show "$base:$policy_path" 2>/dev/null)"; then
  read -r n list counts < <(python3 -I -c '
import json, re, sys, tomllib
try:
    review = tomllib.loads(sys.stdin.read()).get("review", {})
except tomllib.TOMLDecodeError:
    review = {}
n, r = review.get("approvals"), review.get("reviewers", [])
c = review.get("count_reviews", True)
ok = (isinstance(n, int) and not isinstance(n, bool) and n >= 1 and isinstance(r, list)
      and all(isinstance(x, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9-]{0,38}", x) for x in r)
      and isinstance(c, bool))
print(n if ok else 0, json.dumps(r if ok else None, separators=(",", ":")),
      json.dumps(c) if ok else "null")
' <<<"$policy") || undecided "cannot parse $policy_path on $base_name"
  [[ "$n" =~ ^[0-9]+$ && "$n" -ge 1 && "$list" != null && "$counts" =~ ^(true|false)$ ]] ||
    undecided "$policy_path on $base_name has no valid [review] section"
  required="$n"
  reviewers="$list"
  count_reviews="$counts"
  policy_source="$base_name at ${base:0:12}"
fi

# 4b. Signed sign-offs. A maintainer signs a set of entries: an annotated
#     tag unsafe-review/DIGEST/LOGIN whose message is
#         unsafe-review: approve OWNER/REPO DIGEST
#         <blank line>
#         <the entries, one per line; DIGEST is their SHA-256>
#     signed with an SSH key listed in allowed_signers on the base for
#     LOGIN. Each signer has their own tag name, so nobody else's tag can
#     take its place. A signer approves when every entry of this change is
#     among the entries of that signer's valid tags, as many times as the
#     change has it in one of those tags, counting only tags each of whose
#     entries this change makes or holds in the merge result (a '+' line
#     merging leaves in place, a '-' line it leaves out; no signed change
#     passes in part). Entries name unsafe sites by content, not commits,
#     so pushes, rebases and merges of the base keep a sign-off, and signing
#     each PR of a stack covers the stack's combined change. Tags are data:
#     anyone who can push one can make it exist, only a listed key can make
#     it count.
signoffs='[]'
signoff_status=""
signoff_detail=()
sign_off_on=false
if git show "$base:$signers_path" >"$tmp/allowed_signers" 2>/dev/null &&
  grep -qvE '^[[:space:]]*(#|$)' "$tmp/allowed_signers"; then
  sign_off_on=true
  command -v ssh-keygen >/dev/null || undecided "ssh-keygen is not installed; cannot verify sign-offs"
  git for-each-ref --format='delete %(refname)' refs/unsafe-review/tags/ | git update-ref --stdin ||
    undecided "cannot clear old sign-off refs"
  git fetch --quiet --no-tags origin '+refs/tags/unsafe-review/*:refs/unsafe-review/tags/*' ||
    undecided "cannot fetch the sign-off tags"
  mkdir "$tmp/signed"
  repo_lc="${REPO,,}"
  tags_seen=0 tags_valid=0
  while IFS= read -r ref; do
    [[ -n "$ref" ]] || continue
    tags_seen=$((tags_seen + 1))
    name="${ref#refs/unsafe-review/tags/}"
    tag_digest="${name%%/*}"
    tag_login="${name#*/}"
    [[ "$tag_digest" =~ $digest_re && "$tag_login" =~ $login_re ]] || continue
    [[ "$(git cat-file -t "$ref")" == tag ]] || continue
    [[ "$(git cat-file tag "$ref" | sed -n '/^$/q; s/^tag //p')" == "unsafe-review/$name" ]] || continue
    subject="$(git for-each-ref --format='%(contents:subject)' "$ref")"
    [[ "${subject,,}" == "unsafe-review: approve $repo_lc $tag_digest" ]] || continue
    [[ "$(git for-each-ref --format='%(contents:signature)' "$ref" | head -1)" == "-----BEGIN SSH SIGNATURE-----" ]] || continue
    { git for-each-ref --format='%(contents:body)' "$ref" | grep -v '^$' || true; } >"$tmp/body"
    [[ -s "$tmp/body" ]] || continue
    grep -qvE $'^[-+]\t[^\t]+\t' "$tmp/body" && continue
    [[ "$(python3 -I "$change" digest-file "$tmp/body")" == "$tag_digest" ]] || continue
    verified="$(git -c gpg.format=ssh -c gpg.ssh.program=ssh-keygen \
      -c gpg.ssh.allowedSignersFile="$tmp/allowed_signers" -c gpg.program=false \
      -c gpg.ssh.revocationFile= verify-tag --raw "$ref" 2>&1)" || continue
    signer="$(sed -n 's/^Good "git" signature for \([^ ]*\) with .*/\1/p' <<<"$verified" | head -1)"
    [[ "$signer" =~ $login_re && "${signer,,}" == "${tag_login,,}" ]] || continue
    tags_valid=$((tags_valid + 1))
    mkdir -p "$tmp/signed/$signer"
    cp "$tmp/body" "$tmp/signed/$signer/$tag_digest"
  done < <(git for-each-ref --format='%(refname)' refs/unsafe-review/tags/)
  total="$(wc -l <"$tmp/entries")"
  # A tag counts only whole: every entry of it this change makes, or that
  # holds in the merge result (see unsafe-review-change.py covers).
  python3 -I "$change" state "$base" >"$tmp/state" || undecided "cannot read the base's watched lines"
  for d in "$tmp"/signed/*; do
    [[ -d "$d" ]] || continue
    signer="$(basename "$d")"
    missing_n="$(python3 -I "$change" covers "$tmp/entries" "$tmp/state" "$d"/*)" ||
      undecided "cannot check the sign-offs of @$signer"
    [[ "$missing_n" =~ ^[0-9]+$ ]] || undecided "cannot check the sign-offs of @$signer"
    if (( missing_n == 0 )); then
      signoffs="$(jq -c --arg s "$signer" '. + [$s]' <<<"$signoffs")"
      signoff_detail+=("@$signer covers all $total entries")
    else
      signoff_detail+=("@$signer covers $((total - missing_n)) of $total entries")
    fi
  done
  if [[ "$signoffs" != '[]' ]]; then
    signoff_status="signed by $(jq -r 'map("@" + .) | join(", ")' <<<"$signoffs")"
  elif (( ${#signoff_detail[@]} )); then
    signoff_status="incomplete: ${signoff_detail[*]}"
  else
    signoff_status="none ($tags_valid valid sign-off tag(s) of $tags_seen; none from a listed key covers this change)"
  fi
else
  signoff_status="off: $signers_path on $base_name lists no key"
fi

# 5. Every review. Pages follow the API's Link header, so exactly
#    max_pages full pages is complete and one review more is an overflow.
# Pages go to a file, never onto a command line: 5000 reviews exceed the
# kernel's argument size limit.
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
  --argjson signoffs "$signoffs" --argjson count_reviews "$count_reviews" \
  '{author: $author, head: $head, labels: $labels, reviews: $reviews[0],
    required: $required, reviewers: $reviewers, signoffs: $signoffs,
    count_reviews: $count_reviews}' |
  jq -c -f "$decide")" || undecided "cannot evaluate the reviews"

# 6. The PR and the base must still be what was evaluated.
now_json="$(read_pr)"
[[ "$(jq -r .head.sha <<<"$now_json")" == "$head" && "$(jq -r .base.ref <<<"$now_json")" == "$base_ref" ]] ||
  undecided "PR #$PR changed head or base during evaluation; the run for the new state decides"
# ls-remote matches name tails (x/refs/heads/main too): keep the exact ref.
now_base="$(git ls-remote origin "refs/heads/$base_ref" |
  awk -F'\t' -v r="refs/heads/$base_ref" '$2 == r { print $1 }')" || undecided "cannot re-read $base_name"
[[ "$now_base" =~ ^[0-9a-f]{40}([0-9a-f]{24})?$ ]] || undecided "cannot re-read $base_name"
[[ "$now_base" == "$base" ]] ||
  undecided "$base_name moved from ${base:0:12} to ${now_base:0:12} during evaluation; start a new run (push, or remove and re-add the label)"

ok="$(jq -r .ok <<<"$verdict")"
count="$(jq '.approvers | length' <<<"$verdict")"
label="$(jq -r .label <<<"$verdict")"
missing=()
[[ "$label" == true ]] || missing+=("the \`unsafe-review\` label")
(( count >= required )) ||
  if [[ "$count_reviews" == true ]]; then
    missing+=("$((required - count)) more approval(s): a review of \`${head:0:12}\` from an eligible reviewer other than @$author, or a maintainer's signed sign-off of this unsafe change")
  else
    missing+=("$((required - count)) more signed sign-off(s) of this unsafe change (reviews do not count under this policy)")
  fi
joined() { local IFS=';'; printf '%s' "${missing[*]}" | sed 's/;/; /g'; }
{
  if [[ "$ok" == true ]]; then echo "## Unsafe review: complete"
  else echo "## Unsafe review: not met"; fi
  echo
  echo "Merging changes: $(while IFS= read -r c; do printf '%s ' "$(md_safe "$c")"; done <<<"$changed")"
  echo
  if (( ${#missing[@]} )); then
    echo "**Missing:** $(joined)."
    echo
  fi
  evaluated
  if [[ "$count_reviews" == true ]]; then what="approval(s)"; else what="signed sign-off(s), reviews not counted"; fi
  if [[ "$reviewers" == '[]' ]]; then
    echo "| Policy | $policy_source: $required $what |"
  else
    echo "| Policy | $policy_source: $required $what from $(jq -r 'join(", ")' <<<"$reviewers") |"
  fi
  echo "| Reviews read | $(jq length "$tmp/reviews") on $page page(s) |"
  echo "| Unsafe change | \`$digest\` |"
  echo "| Signed sign-off | $signoff_status |"
  if [[ "$label" == true ]]; then echo "| Label | present |"; else echo "| Label | **missing** |"; fi
  echo
  echo "| Counted approvals of \`${head:0:12}\` | |"
  echo "|---|---|"
  jq -r '.approvers[] as $a | "| @\($a) | \(if (.signed | index($a)) then "signed this unsafe change" else "approved the head" end) |"' <<<"$verdict"
  (( count )) || echo "| (none) | |"
  if [[ "$(jq '.ignored | length' <<<"$verdict")" != 0 ]]; then
    echo
    echo "| Not counted | Why |"
    echo "|---|---|"
    jq -r '.ignored[] | "| \(if .login then "@" + .login else "(deleted account)" end) | \(.why) |"' <<<"$verdict"
  fi
} | tee -a "$summary"

if [[ "$ok" != true ]]; then
  {
    echo
    if [[ "$sign_off_on" == true ]]; then
      echo "### To sign off as a maintainer"
      echo
      echo "From your own checkout, with your SSH signing key, run the copy of"
      echo "the sign-off script on \`main\` (never a copy from a PR branch):"
      echo
      # Fully qualified refs only: a pushed tag named origin/main would win
      # over the remote-tracking branch for `git show origin/main:...`. The
      # base branch is printed only when it cannot carry shell syntax.
      if [[ "$base_ref" =~ ^[A-Za-z0-9._/-]+$ && "$base_ref" != -* ]]; then shown_base=" $base_ref"
      else shown_base=" BASE_BRANCH  # the PR's base branch: its name is not printed here, check it"; fi
      echo '```sh'
      echo "git fetch --no-tags origin +refs/heads/main:refs/unsafe-signoff/main && bash <(git show refs/unsafe-signoff/main:tools/ci/unsafe-signoff.sh) $PR$shown_base"
      echo '```'
      echo
      echo "It shows the entries below and the source they record, asks for"
      echo "confirmation, signs them, and restarts this check. A sign-off covers"
      echo "these entries for good: later pushes, rebases and base merges that"
      echo "leave them as they are need nothing more."
    else
      echo "### Signed sign-offs are off"
      echo
      if [[ "$count_reviews" == true ]]; then
        echo "\`$signers_path\` on \`$base_name\` lists no key, so only reviews"
        echo "from people other than @$author count. To sign off as the sole"
        echo "maintainer, first add your SSH public key to that file"
        echo "(docs/UNSAFE-POLICY.md, \"Keys\")."
      else
        echo "\`$signers_path\` on \`$base_name\` lists no key, and reviews do"
        echo "not count under this policy (\`count_reviews = false\`), so no change"
        echo "to unsafe code can pass until the owner lands a key in that file"
        echo "(docs/UNSAFE-POLICY.md, \"Bootstrap\" and \"Keys\")."
      fi
    fi
    echo
    echo "Entries of this change (\`$digest\`):"
    echo
    echo '```'
    cat "$tmp/entries"
    echo '```'
  } | tee -a "$summary"
  echo
  echo "Unsafe review not met: $(joined) (docs/UNSAFE-POLICY.md)."
  exit 1
fi
echo "Unsafe review complete."
