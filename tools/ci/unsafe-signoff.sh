#!/usr/bin/env bash
# KOS-008: sign off a pull request's unsafe change as a maintainer.
#
# Run the copy on main, from your own checkout, with your SSH signing key:
#
#   git fetch --no-tags origin +refs/heads/main:refs/unsafe-signoff/main && bash <(git show refs/unsafe-signoff/main:tools/ci/unsafe-signoff.sh) PR BASE_BRANCH
#
# Keep the fully qualified refs: with `git show origin/main:...`, a tag named
# origin/main (anyone who can push can create one, and fetches copy it) would
# be read before the remote-tracking branch, and you would run its script.
#
# BASE_BRANCH is the branch the PR merges into, as the unsafe-review check
# prints it; for a stacked PR that is its parent's branch, not main. Left
# out, it is asked from GitHub with `gh`; with no answer the script stops
# and asks for it. It is only checked
# against GitHub: what you sign is always the PR's change against main.
#
# Never run a copy from a PR branch: the PR could change what it shows you.
# This script takes everything it relies on (the change script and the list
# of keys) from origin/main, not from the checkout. It:
#   1. fetches main and the PR head;
#   2. builds fzkml-unsafe-audit from main and runs it on the merge result,
#      so the inventory digests you sign are those of the code you are shown
#      (it refuses to go on if the committed inventory does not match);
#   3. computes the PR's unsafe change as entries, exactly as the
#      unsafe-review gate does, and shows them with every added site in
#      full (its lines as main's audit reports them, and every file it
#      includes: text whole, binary as a hex dump), then the diff against
#      main of every file the entries name, or the whole file when a diff
#      would not show its code. Everything is compared with main, never
#      with BASE_BRANCH, which for a stacked PR anyone who can push can
#      change. Anything but printable ASCII is shown as <U+XXXX> (a tab as
#      <TAB>) and lines are cut to the terminal's width, so the PR cannot
#      redraw your terminal, hide text or start a line of its own;
#   4. on "yes", signs the entries with your SSH key as the annotated tag
#      unsafe-review/DIGEST/LOGIN (LOGIN: the name governance/allowed_signers
#      on main gives your key), checks the signature against that file,
#      pushes the tag, and restarts the PR's unsafe-review check by removing
#      and re-adding its label.
#
# A sign-off covers its entries for good: later pushes, rebases and merges
# of the base need nothing more while the PR's entries stay the same, and
# signing each PR of a stack also covers the stack's combined change. It
# counts only whole: a PR that keeps part of what you signed needs signing.
#
# Usage: unsafe-signoff.sh PR [BASE_BRANCH]
# Needs git 2.38+, OpenSSH 8.2+, Python 3.11+, and Rust through rustup (the
# toolchain main pins is installed on first use; the audit is built once per
# version of its source and kept under .git/unsafe-signoff); runs under
# macOS's bash 3.2.
# Signing setup, once:
#   git config --global gpg.format ssh
#   git config --global user.signingkey ~/.ssh/id_ed25519.pub
# The key must be listed in governance/allowed_signers on main as
#   YOUR-GITHUB-LOGIN namespaces="git" ssh-ed25519 AAAA...
# Environment: REPO (owner/name; default from GitHub or the origin URL),
# UNSAFE_SIGNOFF_YES=1 to skip the question (your own scripts only).
# For tests only: UNSAFE_SIGNOFF_AUDIT, UNSAFE_SIGNOFF_CARGO and
# UNSAFE_SIGNOFF_RUSTC name an audit binary and the cargo and rustc it runs
# with, instead of building them from main.
set -euo pipefail

die() { echo "unsafe-signoff: $*" >&2; exit "${code:-1}"; }

[[ $# -ge 1 && $# -le 2 && "$1" =~ ^[0-9]+$ ]] || {
  echo "usage: unsafe-signoff.sh PR [BASE_BRANCH]" >&2
  exit 2
}
pr="$1"

# merge-tree --write-tree is git 2.38; tomllib is Python 3.11.
git_version="$(git version | sed -E 's/^git version ([0-9]+)\.([0-9]+).*/\1 \2/')"
read -r git_major git_minor <<<"$git_version"
if ! [[ "$git_major" =~ ^[0-9]+$ && "$git_minor" =~ ^[0-9]+$ ]] ||
  (( git_major < 2 || (git_major == 2 && git_minor < 38) )); then
  code=2 die "git 2.38 or later is needed ($(git version))"
fi
python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' 2>/dev/null ||
  code=2 die "Python 3.11 or later is needed as python3"
command -v ssh-keygen >/dev/null || code=2 die "ssh-keygen is needed"

cd "$(git rev-parse --show-toplevel)"
for fixed_ref in refs/tags/origin/main refs/heads/origin/main refs/tags/main refs/tags/refs/unsafe-signoff/main; do
  if git show-ref --verify --quiet "$fixed_ref"; then
    echo "warning: $fixed_ref exists in this checkout; a short name like origin/main may" \
      "resolve to it. Delete it (git update-ref -d $fixed_ref) and use the command above." >&2
  fi
done
signers_path=governance/allowed_signers
have_gh=false
command -v gh >/dev/null && have_gh=true

if [[ -z "${REPO:-}" ]]; then
  url="$(git remote get-url origin)"
  # The last two path components of any URL form (https, ssh, scp-like).
  REPO="$(sed -E 's#/+$##; s#\.git$##; s#:#/#g' <<<"$url" | awk -F/ '{ print $(NF-1) "/" $NF }')"
  if $have_gh && full="$(gh api "repos/$REPO" --jq .full_name 2>/dev/null)" && [[ -n "$full" ]]; then
    REPO="$full"
  fi
fi
[[ "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] ||
  code=2 die "cannot tell the repository from '$REPO'; set REPO=owner/name"

gh_base=""
if $have_gh && out="$(gh api "repos/$REPO/pulls/$pr" --jq .base.ref 2>/dev/null)" &&
  [[ "$out" =~ ^[A-Za-z0-9._/-]+$ ]]; then
  gh_base="$out"
fi
[[ -n "${2:-}" || -n "$gh_base" ]] ||
  code=2 die "cannot read PR #$pr's base branch from GitHub; give it: unsafe-signoff.sh $pr BASE_BRANCH"
base_ref="${2:-$gh_base}"
[[ "$base_ref" =~ ^[A-Za-z0-9._/-]+$ ]] || code=2 die "bad base branch '$base_ref'"
if [[ -n "$gh_base" && "$gh_base" != "$base_ref" ]]; then
  echo "warning: PR #$pr merges into $gh_base on GitHub, but you asked for $base_ref;" \
    "the check compares with $gh_base, so this sign-off may not cover it." >&2
fi

git fetch --quiet --no-tags origin \
  "+refs/heads/main:refs/unsafe-signoff/main" \
  "+refs/pull/$pr/head:refs/unsafe-signoff/head"
trusted="$(git rev-parse --verify 'refs/unsafe-signoff/main^{commit}')"
head="$(git rev-parse --verify 'refs/unsafe-signoff/head^{commit}')"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/empty"
git show "$trusted:tools/ci/unsafe-review-change.py" >"$work/change.py" ||
  die "main has no tools/ci/unsafe-review-change.py"
change() { python3 -I "$work/change.py" "$@"; }
# The terminal's width: `show N` cuts lines to it, less N columns for the
# prefix the caller adds, so no PR text starts a screen line of its own.
# The terminal's own width first: tput from macOS's ncurses 5.7, its
# output a pipe here, never asks the terminal and answers 80, and PR text
# wrapped by a narrower terminal would start a screen line without the
# `| ` prefix. With no width to be had, assume a narrow one.
cols="$({ stty size </dev/tty; } 2>/dev/null | awk '{print $2}' || :)"
[[ "$cols" =~ ^[0-9]{1,4}$ && "$cols" -gt 0 ]] || cols="${COLUMNS:-}"
[[ "$cols" =~ ^[0-9]{1,4}$ && "$cols" -gt 0 ]] || cols=40
show() { change sanitize "$((cols - ${1:-0}))"; }
git show "$trusted:$signers_path" >"$work/allowed_signers" 2>/dev/null || : >"$work/allowed_signers"
grep -qvE '^[[:space:]]*(#|$)' "$work/allowed_signers" ||
  die "$signers_path on main lists no key; the gate cannot count a sign-off yet"
# A key line is exactly LOGIN namespaces="git" KEYTYPE BASE64: options or a
# comment could make one key read as another.
signer_re='^[a-z0-9][a-z0-9-]{0,38} namespaces="git" (ssh-ed25519|sk-ssh-ed25519@openssh[.]com|ecdsa-sha2-nistp(256|384|521)|sk-ecdsa-sha2-nistp256@openssh[.]com|ssh-rsa) [A-Za-z0-9+/]+={0,2}$'
while IFS= read -r line; do
  line="$(sed -E 's/[[:space:]]+/ /g; s/^ //; s/ $//' <<<"$line")"
  [[ -z "$line" || "$line" == \#* || "$line" =~ $signer_re ]] ||
    die "$signers_path on main has a line that is not 'LOGIN namespaces=\"git\" KEYTYPE BASE64'"
done <"$work/allowed_signers"

# Your login: the principal allowed_signers on main gives your signing key.
signing_key="$(git config user.signingkey || true)"
[[ -n "$signing_key" ]] || die "set your key first: git config --global user.signingkey ~/.ssh/id_ed25519.pub"
case "$signing_key" in
  key::*) pub="${signing_key#key::}" ;;
  \~/*) key_file="$HOME/${signing_key#\~/}" ;;
  *) key_file="$signing_key" ;;
esac
if [[ -z "${pub:-}" ]]; then
  [[ "$key_file" == *.pub || ! -f "$key_file.pub" ]] || key_file="$key_file.pub"
  [[ -f "$key_file" ]] || die "cannot read your signing key $key_file"
  pub="$(head -1 "$key_file")"
fi
read -r key_type key_b64 _ <<<"$pub"
[[ -n "${key_b64:-}" ]] || die "user.signingkey must be a public key or the path of one"
# Values reach awk through ENVIRON, never -v, which rewrites backslashes.
login="$(k="$key_type $key_b64" awk '
  /^[[:space:]]*(#|$)/ { next }
  NF == 4 && $3 " " $4 == ENVIRON["k"] { print $1; exit }' "$work/allowed_signers")"
[[ -n "$login" ]] || die "your signing key is not in $signers_path on main"
[[ "$login" =~ ^[a-z0-9]([a-z0-9-]{0,38})$ ]] ||
  die "$signers_path on main names your key '$login'; it must be one GitHub login"

# Git without your global or system configuration for everything that reads
# the PR, and without any work tree, so no .gitattributes, diff driver or
# textconv of yours or the PR's applies.
pure_git() {
  GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_LITERAL_PATHSPECS=1 \
    git --work-tree="$work/empty" "$@"
}

mt_code=0
# What you sign is the PR's change against main, the only branch the
# check judges, never against BASE_BRANCH: for a stacked PR anyone who can
# push decides what its parent branch holds, and so which entries a change
# against it would leave out. A stacked child's sign-off then also holds
# its parent's entries; once the parent merges they hold on main, and the
# child's sign-off still counts whole.
mt_out="$(pure_git merge-tree --write-tree --no-messages "$trusted" "$head")" || mt_code=$?
if (( mt_code == 1 )); then
  die "PR #$pr conflicts with main; merge main into it first"
elif (( mt_code != 0 )); then
  code=2 die "git merge-tree failed (status $mt_code)"
fi
merged="${mt_out%%$'\n'*}"

# The merge result as the gate sees it: no symbolic links or submodules.
special="$(pure_git ls-tree -r --full-tree "$merged" |
  awk -F'\t' '/^(120000|160000) / { if (n++ < 5) printf "%s ", $2 }' |
  LC_ALL=C tr -cd '[:print:]')"
[[ -z "$special" ]] ||
  die "the merge result has a symbolic link or submodule ($special); the check refuses it, so nothing to sign"

# The inventory digests are what you sign, and you cannot check a digest
# against code by eye. So the audit from main (never the PR's) checks that
# the committed inventory is exactly what the code of the merge result
# produces, as the gate does: on the files written out from git objects,
# with the toolchain's own cargo and rustc (not the PR's
# rust-toolchain.toml), offline, in an empty environment.
if [[ -n "${UNSAFE_SIGNOFF_AUDIT:-}" ]]; then
  audit_bin="$UNSAFE_SIGNOFF_AUDIT"
  real_cargo="${UNSAFE_SIGNOFF_CARGO:?set UNSAFE_SIGNOFF_CARGO with UNSAFE_SIGNOFF_AUDIT}"
  real_rustc="${UNSAFE_SIGNOFF_RUSTC:?set UNSAFE_SIGNOFF_RUSTC with UNSAFE_SIGNOFF_AUDIT}"
else
  command -v rustup >/dev/null || code=2 die "rustup is needed to build the unsafe audit from main"
  mkdir "$work/toolchain"
  git show "$trusted:rust-toolchain.toml" >"$work/toolchain/rust-toolchain.toml" ||
    die "main has no rust-toolchain.toml"
  real_cargo="$(cd "$work/toolchain" && rustup which cargo)" || code=2 die "cannot find main's cargo"
  real_rustc="$(cd "$work/toolchain" && rustup which rustc)" || code=2 die "cannot find main's rustc"
  key="$(git rev-parse "$trusted:tools/unsafe-audit")-$(git rev-parse "$trusted:Cargo.lock")-$(git rev-parse "$trusted:Cargo.toml")-$(git rev-parse "$trusted:rust-toolchain.toml")"
  cache="$(cd "$(git rev-parse --git-common-dir)" && pwd)/unsafe-signoff/audit-$key"
  audit_bin="$cache/fzkml-unsafe-audit"
  if [[ ! -x "$audit_bin" ]]; then
    echo "Building fzkml-unsafe-audit from main (once per version)..."
    mkdir "$work/main"
    change extract "$trusted" "$work/main" || die "cannot write out main"
    (cd "$work/main" && cargo build --quiet --release --locked \
      --manifest-path tools/unsafe-audit/Cargo.toml -p fzkml-unsafe-audit \
      --target-dir "$work/main-target") || die "cannot build fzkml-unsafe-audit from main"
    mkdir -p "$cache"
    cp "$work/main-target/release/fzkml-unsafe-audit" "$audit_bin.tmp"
    mv "$audit_bin.tmp" "$audit_bin"
  fi
fi
mkdir "$work/tree" "$work/home" "$work/cargo-home"
ex_code=0
change extract "$merged" "$work/tree" 2>"$work/extract.err" || ex_code=$?
if (( ex_code != 0 )); then
  show <"$work/extract.err" >&2
  die "cannot write out the merge result as the check does (status $ex_code); nothing signed"
fi
printf '#!/bin/sh\nexec "$@"\n' >"$work/passthrough"
chmod +x "$work/passthrough"
run_audit() {
  (cd "$work/tree" && env -i PATH=/usr/bin:/bin \
    HOME="$work/home" CARGO_HOME="$work/cargo-home" CARGO="$real_cargo" \
    RUSTC="$real_rustc" RUSTC_WRAPPER="$work/passthrough" \
    RUSTC_WORKSPACE_WRAPPER="$work/passthrough" CARGO_NET_OFFLINE=true \
    CARGO_TERM_COLOR=never "$audit_bin" "$@")
}
audit_code=0
audit_out="$(run_audit check 2>&1)" || audit_code=$?
if (( audit_code != 0 )); then
  tail -30 <<<"$audit_out" | show >&2
  if (( audit_code == 1 )); then
    die "the unsafe audit from main fails on the merge result: the committed inventory does not match the code, or the policy is violated; nothing signed"
  fi
  code=2 die "the unsafe audit from main could not run on the merge result (status $audit_code); nothing signed"
fi
# Where each site is and which files its digest covers, from the same audit.
sites_code=0
run_audit sites >"$work/sites" 2>"$work/sites.err" || sites_code=$?
if (( sites_code != 0 )); then
  show <"$work/sites.err" >&2
  code=2 die "the unsafe audit from main cannot list the sites of the merge result (status $sites_code); nothing signed"
fi

ch_code=0
change "$trusted" "$merged" entries >"$work/entries" 2>"$work/entries.err" || ch_code=$?
if (( ch_code != 0 )); then
  show <"$work/entries.err" >&2
  die "cannot compute the unsafe change (status $ch_code); nothing signed"
fi
if [[ ! -s "$work/entries" ]]; then
  echo "Merging PR #$pr into main changes no unsafe site, allow-list entry, key, toolchain, cargo config line or file of the check itself; nothing to sign."
  exit 0
fi
digest="$(change digest-file "$work/entries")"
tag="unsafe-review/$digest/$login"

echo "PR #$pr (head ${head:0:12}, into $base_ref on GitHub) against main (${trusted:0:12}) in $REPO, signing as $login"
echo
echo "== Entries to sign (what the sign-off covers) =="
show <"$work/entries"
echo
# Inventory entries are +/-, the file, then crate, file, item, kind, digest
# and, for a repeated line, #N. Anything else is not what the audit writes.
bad_entry="$(awk -F'\t' '$2 == "unsafe-inventory.txt" &&
  !((NF == 7 || (NF == 8 && $8 ~ /^#[0-9]+$/)) &&
    $7 ~ /^[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]$/) { print NR; exit }' "$work/entries")"
[[ -z "$bad_entry" ]] || die "inventory entry $bad_entry does not have the audit's columns; nothing signed"
bad_entry="$(awk -F'\t' '!($1 ~ /^[-+]$/ && NF >= 3 && $2 ~ /^[A-Za-z0-9._-]+(\/[A-Za-z0-9._-]+)*$/) { print NR; exit }' "$work/entries")"
[[ -z "$bad_entry" ]] || die "entry $bad_entry does not name a plain path; nothing signed"
# What each added inventory entry's digest covers, in full: the site's
# lines and every file it includes, from the merge result. A digest names
# content, not a commit, so a sign-off holds wherever that content appears;
# what you see here must not depend on BASE_BRANCH.
plain_re='^[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*$'
awk -F'\t' '$1 == "+" && $2 == "unsafe-inventory.txt" {
  print $3 "\t" $4 "\t" $5 "\t" $6 "\t" $7 }' "$work/entries" | LC_ALL=C sort -u >"$work/added"
: >"$work/includes"
if [[ -s "$work/added" ]]; then
  echo "== Added sites in full, from the merge result (every line prefixed with '| ') =="
  while IFS= read -r entry; do
    e="$entry" awk -F'\t' 'NF >= 7 && $1 "\t" $2 "\t" $3 "\t" $4 "\t" $5 == ENVIRON["e"]' \
      "$work/sites" >"$work/where"
    [[ -s "$work/where" ]] ||
      die "main's audit reports no site for an added inventory entry; nothing signed"
    while IFS=$'\t' read -r _ file _ _ _ first last rest; do
      if ! [[ "$file" =~ $plain_re && "$first" =~ ^[0-9]+$ && "$last" =~ ^[0-9]+$ ]] ||
        (( first < 1 || first > last )); then
        die "main's audit reports a site it cannot show; nothing signed"
      fi
      printf -- '-- %s\n' "$entry" | show
      printf '   %s lines %s-%s:\n' "$file" "$first" "$last" | show
      change sanitize "$((cols - 2))" "$first" "$last" <"$work/tree/$file" | sed 's/^/| /'
      if [[ -n "$rest" ]]; then
        tr '\t' '\n' <<<"$rest" >>"$work/includes"
      fi
    done <"$work/where"
  done <"$work/added"
  echo
fi
if [[ -s "$work/includes" ]]; then
  echo "== Files those sites include, whole (their bytes are part of the digests) =="
  while IFS= read -r inc; do
    [[ "$inc" =~ $plain_re && -f "$work/tree/$inc" && ! -L "$work/tree/$inc" ]] ||
      die "a site includes a file that cannot be shown; nothing signed"
    size="$(wc -c <"$work/tree/$inc" | tr -d ' ')"
    sum="$(change digest-file "$work/tree/$inc")"
    # Text: UTF-8 with no control bytes but tab, LF and CR; anything else
    # (machine code, data) is shown as hex.
    if ! python3 -I -c 'import sys
b = open(sys.argv[1], "rb").read()
b.decode("utf-8")
sys.exit(any(c < 32 and c not in (9, 10, 13) or c == 127 for c in b))' "$work/tree/$inc" 2>/dev/null; then
      (( size <= 65536 )) ||
        die "$inc is a binary file of $size bytes included by a site; too large to show here, so nothing signed"
      printf -- '-- %s: binary, %s bytes, sha256 %s, as hex:\n' "$inc" "$size" "$sum" | show
      od -An -tx1 -v "$work/tree/$inc" | sed 's/^/| /'
    else
      printf -- '-- %s: text, %s bytes, sha256 %s:\n' "$inc" "$size" "$sum" | show
      change sanitize "$((cols - 2))" 1 0 <"$work/tree/$inc" | sed 's/^/| /'
    fi
  done < <(LC_ALL=C sort -u "$work/includes")
  echo
fi
# Context: the files the entries name, against main. A file main records
# and merging changes is shown as a diff from main; any other (new to the
# scan, or the same as on main) is shown whole.
files=()
while IFS= read -r f; do
  files+=("$f")
done < <(awk -F'\t' '$2 == "unsafe-inventory.txt" && $4 != "" { print $4 }' "$work/entries" | LC_ALL=C sort -u)
n_entries="$(wc -l <"$work/entries" | tr -d ' ')"
if (( ${#files[@]} )); then
  { git show "$trusted:unsafe-inventory.txt" 2>/dev/null || true; } |
    awk -F'\t' '!/^#/ && NF >= 5 { print $2 }' | LC_ALL=C sort -u >"$work/main-files"
  pure_git diff --name-only "$trusted" "$merged" -- "${files[@]}" | LC_ALL=C sort -u >"$work/changed-files"
  diffed=()
  whole=()
  for f in "${files[@]}"; do
    if grep -qxF -- "$f" "$work/main-files" && grep -qxF -- "$f" "$work/changed-files"; then
      diffed+=("$f")
    elif pure_git cat-file -e "$merged:$f" 2>/dev/null; then
      whole+=("$f")
    fi
  done
  if (( ${#diffed[@]} )); then
    echo "== Diff against main of the files those entries name (every line prefixed with '| ') =="
    pure_git --no-pager diff --text --no-color --no-ext-diff --no-textconv \
      "$trusted" "$merged" -- "${diffed[@]}" | show 2 | sed 's/^/| /'
    echo
  fi
  if (( ${#whole[@]} )); then
    echo "== Shown whole: main's inventory does not name these files, or they are the same as on main =="
    empty_tree="$(pure_git hash-object -t tree /dev/null)"
    pure_git --no-pager diff --text --no-color --no-ext-diff --no-textconv \
      "$empty_tree" "$merged" -- "${whole[@]}" | show 2 | sed 's/^/| /'
    echo
  fi
fi
# The check's own files (the audit, the gate, its workflows): how they
# differ from main. Their entries name whole-file digests.
check_files=()
while IFS= read -r f; do
  check_files+=("$f")
done < <(awk -F'\t' '$3 ~ /^sha256:[0-9a-f]+$/ { print $2 }' "$work/entries" | LC_ALL=C sort -u)
if (( ${#check_files[@]} )); then
  pure_git diff --name-only "$trusted" "$merged" -- "${check_files[@]}" | LC_ALL=C sort -u >"$work/check-changed"
  check_diffed=()
  check_whole=()
  for f in "${check_files[@]}"; do
    if grep -qxF -- "$f" "$work/check-changed"; then
      check_diffed+=("$f")
    elif pure_git cat-file -e "$merged:$f" 2>/dev/null; then
      check_whole+=("$f")
    fi
  done
  if (( ${#check_diffed[@]} )); then
    echo "== The check itself changes: diff against main of its files (every line prefixed with '| ') =="
    pure_git --no-pager diff --text --no-color --no-ext-diff --no-textconv \
      "$trusted" "$merged" -- "${check_diffed[@]}" | show 2 | sed 's/^/| /'
    echo
  fi
  if (( ${#check_whole[@]} )); then
    echo "== Files of the check these entries name, the same as on main, shown whole =="
    empty_tree="$(pure_git hash-object -t tree /dev/null)"
    pure_git --no-pager diff --text --no-color --no-ext-diff --no-textconv \
      "$empty_tree" "$merged" -- "${check_whole[@]}" | show 2 | sed 's/^/| /'
    echo
  fi
fi
# Keys: what each added signing key is, by fingerprint, and whose.
key_warn=0
if awk -F'\t' -v p="$signers_path" '$1 == "+" && $2 == p { f = 1 } END { exit !f }' "$work/entries"; then
  echo "== Signing keys this adds (a key listed here can sign off any unsafe code) =="
  while IFS= read -r line; do
    [[ "$line" =~ $signer_re ]] ||
      die "the PR adds a key line that is not 'LOGIN namespaces=\"git\" KEYTYPE BASE64'; nothing signed"
    read -r principals _ ktype kb64 <<<"$line"
    printf '%s %s\n' "$ktype" "$kb64" >"$work/newkey.pub"
    fp="$(ssh-keygen -lf "$work/newkey.pub" 2>/dev/null | awk '{ print $2 }')" || fp=""
    [[ -n "$fp" ]] ||
      die "the PR adds a key line ssh-keygen cannot read (for $principals); nothing signed"
    if [[ "$ktype $kb64" == "$key_type $key_b64" && "$principals" == "$login" ]]; then
      whose="your own key"
    elif [[ "$ktype $kb64" == "$key_type $key_b64" ]]; then
      whose="YOUR OWN KEY, for another login"
      key_warn=1
    else
      whose="NOT your key"
      key_warn=1
    fi
    printf -- '-- %s: %s %s, %s\n' "$principals" "$ktype" "$fp" "$whose" | show
    name="$principals"
    if n="$name" k="$ktype $kb64" awk '
      /^[[:space:]]*(#|$)/ { next }
      tolower($1) != tolower(ENVIRON["n"]) && $3 " " $4 == ENVIRON["k"] { f = 1 }
      END { exit !f }' "$work/allowed_signers"; then
      key_warn=1
      printf '   WARNING: main already lists this key for another login\n'
    fi
    if n="$name" k="$ktype $kb64" awk '
      /^[[:space:]]*(#|$)/ { next }
      tolower($1) == tolower(ENVIRON["n"]) && $3 " " $4 != ENVIRON["k"] { f = 1 }
      END { exit !f }' "$work/allowed_signers"; then
      key_warn=1
      if [[ "$name" == "$login" ]]; then
        echo "   WARNING: this gives YOUR login $login a key other than the one main lists for you"
      else
        printf '   WARNING: main already lists a different key for %s\n' "$name" | show
      fi
    fi
  done < <(awk -F'\t' -v p="$signers_path" '$1 == "+" && $2 == p { print $3 }' "$work/entries")
  echo
fi
# The entries again, last, so no diff text can stand in for them above the
# question.
echo "== The $n_entries entries you are signing (again) =="
show <"$work/entries"
echo
echo "Tag: $tag"
echo

if [[ "${UNSAFE_SIGNOFF_YES:-}" != 1 ]]; then
  read -r -p "Have you reviewed these $n_entries entries and the code they record, and do you sign them off? Type 'yes': " answer </dev/tty
  [[ "$answer" == yes ]] || { echo "Not signed."; exit 1; }
  if (( key_warn )); then
    read -r -p "This adds a signing key that is not yours, or changes whose key a login has. Type 'add key' to sign anyway: " answer </dev/tty
    [[ "$answer" == "add key" ]] || { echo "Not signed."; exit 1; }
  fi
fi

{
  echo "unsafe-review: approve $REPO $digest"
  echo
  cat "$work/entries"
} >"$work/message"

# A ref named unsafe-review or unsafe-review/DIGEST, or one below your
# tag's name, would stop git from creating your tag (a ref cannot be both a
# name and a directory). None of them can be a valid sign-off: a fetch can
# bring them in, so remove local copies first.
blocks_tag() { # blocks_tag REF: whether REF stands where the tag must go
  [[ "$1" == refs/tags/unsafe-review || "$1" == "refs/tags/unsafe-review/$digest" ||
     "$1" == "refs/tags/$tag/"* ]]
}
# On a case-insensitive file system (macOS) UNSAFE-REVIEW, or unsafe-review
# with a long s, blocks too, so every local tag is compared case-folded the
# way Unicode folds case (digest and login are already lower-case ASCII).
# Names are read as bytes between NULs: a ref name may hold any byte but
# control characters, including ones that are not UTF-8 or that Python
# counts as line breaks.
blockers='import os, sys, unicodedata as u
want, below = "refs/tags/" + os.environ["TAG"], "refs/tags/" + os.environ["TAG"] + "/"
for raw in sys.stdin.buffer.read().split(b"\0"):
    r = raw.decode("utf-8", "surrogateescape").strip("\n")
    f = u.normalize("NFKC", u.normalize("NFKC", r).casefold())
    if f in ("refs/tags/unsafe-review", want.rsplit("/", 1)[0]) or f.startswith(below):
        sys.stdout.buffer.write(r.encode("utf-8", "surrogateescape") + b"\0")'
while IFS= read -r -d '' ref; do
  git update-ref -d "$ref"
  printf "Removed the local %s: it blocked your tag's name.\n" "$ref" | show
done < <(git for-each-ref --format='%(refname)%00' refs/tags/ | TAG="$tag" python3 -I -c "$blockers")
git -c gpg.format=ssh tag -s -f --cleanup=verbatim -F "$work/message" "$tag" "$head" >/dev/null
verified="$(git -c gpg.format=ssh -c gpg.ssh.allowedSignersFile="$work/allowed_signers" \
  verify-tag --raw "refs/tags/$tag" 2>&1)" || {
  git tag -d "$tag" >/dev/null
  die "your signature does not verify against $signers_path on main; not pushed"
}
grep -q "^Good \"git\" signature for $login with " <<<"$verified" || {
  git tag -d "$tag" >/dev/null
  die "the tag verifies for another principal than $login; not pushed"
}

# The tag name carries your login, so only your key can make a tag at that
# name count. Whatever is there on origin is replaced: an earlier sign-off of
# yours for the same entries, or a tag someone else pushed to block yours.
# The refs that block it locally block it on origin too; remove them there.
# ls-remote matches patterns at the end of a name, so only exact names pass.
while IFS= read -r ref; do
  blocks_tag "$ref" || continue
  # The name is the PR's choice: git's messages and ours go through show.
  git push --quiet origin --delete "$ref" 2>"$work/push.err" || {
    show <"$work/push.err" >&2
    die "cannot remove a ref on origin that blocks your tag's name"
  }
  printf "Removed %s from origin: it blocked your tag's name.\n" "$ref" | show
done < <(git ls-remote --refs origin refs/tags/unsafe-review "refs/tags/unsafe-review/$digest" \
  "refs/tags/$tag/*" | cut -f2)
git push --quiet --force origin "refs/tags/$tag"
echo "Signed and pushed $tag."

# pull_request_target has no tag event. Removing and re-adding the label
# starts a fresh trusted run with the current base's gate; later pushes find
# the sign-off on their own.
restarted=false
if $have_gh; then
  gh api -X DELETE "repos/$REPO/issues/$pr/labels/unsafe-review" >/dev/null 2>&1 || true
  gh api -X POST "repos/$REPO/issues/$pr/labels" -f 'labels[]=unsafe-review' >/dev/null 2>&1 &&
    restarted=true
fi
if $restarted; then
  echo "Restarted the unsafe-review check on PR #$pr (label removed and re-added)."
else
  echo "Remove and re-add the unsafe-review label on PR #$pr to restart its check."
fi
