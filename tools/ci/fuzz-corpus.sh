#!/usr/bin/env bash
# KOS-710: keep the fuzzing corpus between runs. Run by
# .github/workflows/os-security.yml.
#
#   tools/ci/fuzz-corpus.sh restore DIR   the corpus of the last good run on main
#   tools/ci/fuzz-corpus.sh minimise DIR  drop inputs that add no coverage
#
# restore needs `gh` with GH_TOKEN (actions: read) and GH_REPO. No earlier
# corpus is not an error: fuzzing then starts from the committed seeds. A
# corpus is data for the parsers under test; nothing in it is run.
set -euo pipefail

[[ $# -eq 2 ]] || { echo "usage: fuzz-corpus.sh restore|minimise DIR" >&2; exit 2; }
dir="$2"
mkdir -p "$dir"
dir="$(cd "$dir" && pwd)"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

count() { find "$1" -type f | wc -l; }

case "$1" in
  restore)
    run="$(gh api "repos/$GH_REPO/actions/workflows/os-security.yml/runs?branch=main&status=success&per_page=20" \
      --jq '[.workflow_runs[] | select(.event == "schedule" or .event == "workflow_dispatch")][0].id // empty')"
    if [[ -z "$run" ]]; then
      echo "no earlier run on main: starting from the committed seeds" | tee -a "$summary"
      exit 0
    fi
    if gh run download "$run" --repo "$GH_REPO" --name untrusted-fuzz-corpus --dir "$dir"; then
      echo "restored $(count "$dir") inputs from run $run" | tee -a "$summary"
    else
      echo "::warning::no corpus could be restored from run $run (expired?); starting from the committed seeds"
      echo "corpus of run $run not restored: starting from the committed seeds" >> "$summary"
    fi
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
      done <<'TARGETS'
fzkml-boot-info validate
fzkml-elf parse
fzkml-acpi tables
TARGETS
      echo
    } | tee -a "$summary"
    ;;
  *) echo "unknown command: $1" >&2; exit 2 ;;
esac
