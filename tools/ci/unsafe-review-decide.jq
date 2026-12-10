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
#   is not the PR author, is not a bot, is an owner, member or collaborator
#   of the repository, and, when the base branch's policy names reviewers,
#   is one of them.

def why_not($in):
  .user.login as $login
  | if .state != "APPROVED" then "latest review is \(.state | ascii_downcase)"
  elif .commit_id != $in.head then "approved \(.commit_id[0:7]), not the head"
  elif $login == $in.author then "is the PR author"
  elif (.user.type // "User") != "User" then "is a \(.user.type | ascii_downcase)"
  elif ([.author_association] | inside(["OWNER", "MEMBER", "COLLABORATOR"]) | not)
    then "is not a collaborator (\(.author_association // "unknown"))"
  elif ($in.reviewers | length) > 0 and ($in.reviewers | index($login) | not)
    then "is not in [review] reviewers"
  else null end;

. as $in
| [ $in.reviews[]
    | select(.state == "APPROVED" or .state == "CHANGES_REQUESTED" or .state == "DISMISSED") ]
| group_by(.user.login)
| map(sort_by(.submitted_at, .id) | last)
| map({login: .user.login, why: why_not($in)}) as $latest
| ($in.labels | index("unsafe-review") != null) as $label
| ([ $latest[] | select(.why == null) | .login ]) as $approvers
| {
    label: $label,
    required: $in.required,
    approvers: $approvers,
    ignored: [ $latest[] | select(.why != null) ],
    ok: ($label and ($approvers | length) >= $in.required)
  }
