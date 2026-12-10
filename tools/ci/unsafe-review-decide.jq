# KOS-008: decide whether a PR's unsafe review is complete. Pure: no network,
# no git. Run by tools/ci/unsafe-review-gate.sh and tested offline by
# tools/ci/unsafe-review-test.sh.
#
# Input:  {author, head, labels: [name], reviews: [GitHub review objects],
#          required: N, reviewers: [login]}
# Output: {label, required, approvers: [login], ignored: [{login, why}], ok}
#
# Rules (docs/UNSAFE-POLICY.md):
# - Only APPROVED, CHANGES_REQUESTED and DISMISSED reviews are decisive;
#   comments never change a reviewer's standing.
# - Each reviewer's latest decisive review counts, ordered by submission
#   time and then by review id.
# - It counts as an approval only if it approves the current head, its author
#   is not the PR author, is a user account (not a bot, app or deleted
#   account), is an owner, member or collaborator
#   of the repository, and, when the base branch's policy names reviewers,
#   is one of them.

def why_not($in):
  (.user.login? // null) as $login
  | if ($login | type) != "string" then "reviewer account no longer exists"
  elif .state != "APPROVED" then "latest review is \(.state | ascii_downcase)"
  elif .commit_id != $in.head then "stale: approved \((.commit_id // "an unknown commit")[0:12]), not the head \($in.head[0:12])"
  elif $login == $in.author then "is the PR author (self-approval)"
  elif .user.type != "User" then "is not a user account (\(.user.type // "unknown"))"
  elif ([.author_association] | inside(["OWNER", "MEMBER", "COLLABORATOR"]) | not)
    then "is not a collaborator (\(.author_association // "unknown"))"
  elif ($in.reviewers | length) > 0 and ($in.reviewers | index($login) | not)
    then "is not in [review] reviewers"
  else null end;

. as $in
| [ $in.reviews[]
    | select(.state == "APPROVED" or .state == "CHANGES_REQUESTED" or .state == "DISMISSED") ]
| group_by(.user.login? // null)
| map(sort_by(.submitted_at // "", .id // 0) | last)
| map({login: (.user.login? // null), why: why_not($in)}) as $latest
| ($in.labels | index("unsafe-review") != null) as $label
| ([ $latest[] | select(.why == null) | .login ]) as $approvers
| {
    label: $label,
    required: $in.required,
    approvers: $approvers,
    ignored: [ $latest[] | select(.why != null) ],
    ok: ($label and ($approvers | length) >= $in.required)
  }
# changed
