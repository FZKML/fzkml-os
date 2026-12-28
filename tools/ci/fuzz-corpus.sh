#!/usr/bin/env bash
# KOS-710: keep the fuzzing corpus between runs. Run by
# .github/workflows/os-security.yml.
#
#   tools/ci/fuzz-corpus.sh restore DIR   the last corpus kept by a run on main
#   tools/ci/fuzz-corpus.sh minimise DIR  drop inputs that add no coverage
#
# restore needs `gh` with GH_TOKEN (actions: read) and GH_REPO. No earlier
# corpus is not an error: fuzzing then starts from the committed seeds. One
# that exists but cannot be fetched is an error. DIR is emptied first. A
# corpus is data for the parsers under test; nothing in it is run.
set -euo pipefail

[[ $# -eq 2 ]] || { echo "usage: fuzz-corpus.sh restore|minimise DIR" >&2; exit 2; }
dir="$2"
mkdir -p "$dir"
dir="$(cd "$dir" && pwd)"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

# "crate target"; test_fuzz_targets.py holds this to crates/*/fuzz.
targets="fzkml-boot-info validate
fzkml-elf parse
fzkml-acpi tables
fzkml-syscall dispatch
fzkml-cpio cpio
fzkml-pci config
fzkml-virtio block
fzkml-virtio net
fzkml-graph model
fzkml-package package
fzkml-link link"

count() { find "$1" -type f | wc -l; }

case "$1" in
  restore)
    # The artifact is uploaded only after fuzzing and minimising succeeded, so
    # it is a good corpus even if another job of that run failed (a new
    # advisory, say). A fork's branch can also be called main, and its runs
    # upload to this repository: take only what this repository's main made.
    found="$(gh api "repos/$GH_REPO/actions/artifacts?name=untrusted-fuzz-corpus&per_page=100" --jq '
      [.artifacts[] | select(.expired == false and .workflow_run.head_branch == "main"
        and .workflow_run.head_repository_id == .workflow_run.repository_id)]
      | sort_by(.created_at) | last | .workflow_run.id // empty')"
    if [[ -z "$found" ]]; then
      echo "Corpus: none kept from an earlier run on main; starting from the committed seeds" | tee -a "$summary"
      exit 0
    fi
    # From here a corpus exists, so not getting it is a failure: starting over
    # without saying so would throw away what the earlier runs found.
    for attempt in 1 2 3; do
      rm -rf "$dir"
      mkdir -p "$dir"
      if gh run download "$found" --repo "$GH_REPO" --name untrusted-fuzz-corpus --dir "$dir"; then break; fi
      [[ "$attempt" -lt 3 ]] || { echo "::error::the corpus of run $found exists but could not be downloaded"; exit 1; }
      sleep "${FUZZ_CORPUS_RETRY_SECONDS:-10}"
    done
    {
      echo "Corpus: restored from run $found"
      echo
      while read -r _ target; do
        [[ -d "$dir/$target-corpus" ]] || { echo "- \`$target\`: new, no kept inputs"; continue; }
        echo "- \`$target\`: $(count "$dir/$target-corpus") inputs"
      done <<<"$targets"
      echo
    } | tee -a "$summary"
    [[ "$(count "$dir")" -gt 0 ]] || { echo "::error::the corpus of run $found is empty"; exit 1; }
    ;;
  minimise)
    nightly="$(cargo run -q -p fzkml-deps-ledger --locked -- tool-version rust-nightly)"
    {
      echo "## Corpus"
      echo
      echo "| Target | Inputs before | After |"
      echo "|---|---|---|"
      while read -r crate target; do
        corpus="$dir/$target-corpus"
        [[ -d "$corpus" ]] || { echo "no corpus for $target in $dir" >&2; exit 1; }
        before="$(count "$corpus")"
        (cd "crates/$crate" && cargo "+$nightly" fuzz cmin --fuzz-dir fuzz "$target" "$corpus") >&2
        echo "| \`$target\` | $before | $(count "$corpus") |"
      done <<<"$targets"
      echo
    } | tee -a "$summary"
    ;;
  *) echo "unknown command: $1" >&2; exit 2 ;;
esac
