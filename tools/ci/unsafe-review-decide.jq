# KOS-008: decide whether a PR's unsafe review is complete. Pure: no network,
# no git. Run by tools/ci/unsafe-review-gate.sh and tested offline by
# tools/ci/unsafe-review-test.sh.
#
# Input:  {author, head, labels: [name], reviews: [GitHub review objects],
#          required: N, reviewers: [login], signoffs: [login],
#          count_reviews: bool (absent means true)}
# Output: {label, required, approvers: [login], signed: [login],
#          ignored: [{login, why}], ok}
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
# - A signed sign-off (signoffs: logins whose SSH signature over this PR's
#   unsafe change the gate verified against the base's allowed_signers)
#   counts as that person's approval, also for the PR author: the signature
#   is the human act that an agent acting as the author cannot produce. When
#   the policy names reviewers, the signer must be one of them. A person who
#   both approves and signs counts once. Logins are compared without case,
#   as GitHub compares them.
# - With count_reviews false, no review counts, only signed sign-offs: while
#   agents act with the maintainer's account, a review from it shows nothing
#   about whether a person looked.

def lc: if type == "string" then ascii_downcase else . end;

def why_not($in):
  (.user.login? // null) as $login
  | if ($login | type) != "string" then "reviewer account no longer exists"
  elif $in.count_reviews == false then "reviews do not count ([review] count_reviews = false); only signed sign-offs do"
  elif .state != "APPROVED" then "latest review is \(.state | ascii_downcase)"
  elif .commit_id != $in.head then "stale: approved \((.commit_id // "an unknown commit")[0:12]), not the head \($in.head[0:12])"
  elif ($login | lc) == ($in.author | lc) then "is the PR author (self-approval)"
  elif .user.type != "User" then "is not a user account (\(.user.type // "unknown"))"
  elif ([.author_association] | inside(["OWNER", "MEMBER", "COLLABORATOR"]) | not)
    then "is not a collaborator (\(.author_association // "unknown"))"
  elif ($in.reviewers | length) > 0 and ($in.reviewers | map(lc) | index($login | lc) | not)
    then "is not in [review] reviewers"
  else null end;

. as $in
| [ $in.reviews[]
    | select(.state == "APPROVED" or .state == "CHANGES_REQUESTED" or .state == "DISMISSED") ]
| group_by(.user.login? // null | lc)
| map(sort_by(.submitted_at // "", .id // 0) | last)
| map({login: (.user.login? // null), why: why_not($in)}) as $latest
| ($in.labels | index("unsafe-review") != null) as $label
| ($in.signoffs // [] | map(lc) | unique) as $signers
| def listed($s): ($in.reviewers | length) == 0 or ($in.reviewers | map(lc) | index($s) != null);
  [ $signers[] | select(listed(.)) ] as $signed
| [ $signers[] | select(listed(.) | not)
    | {login: ., why: "signed, but is not in [review] reviewers"} ] as $unlisted
| ([ $latest[] | select(.why == null) | .login | lc ] + $signed | unique) as $approvers
| {
    label: $label,
    required: $in.required,
    approvers: $approvers,
    signed: $signed,
    ignored: ([ $latest[] | select(.why != null) ] + $unlisted),
    ok: ($label and ($approvers | length) >= $in.required)
  }
