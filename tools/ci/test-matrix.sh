#!/usr/bin/env bash
# KOS-015: generate the test matrix from evidence records and fail if the
# committed docs/hardware/test-matrix.md differs. Run by
# .github/workflows/test-matrix.yml and runnable locally.
#
#   tools/ci/test-matrix.sh [OUT_DIR]     (default: target/test-matrix)
set -euo pipefail

out="${1:-target/test-matrix}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
mkdir -p "$out"

printf '\n== generator tests\n'
python3 -I -m unittest discover -s tools/matrix -p 'test_*.py'

records=()
if [[ -d evidence ]]; then
  while IFS= read -r -d '' f; do records+=("$f"); done \
    < <(find evidence/emulator evidence/physical -name '*.json' -print0 2>/dev/null | sort -z)
fi
if [[ ${#records[@]} -gt 0 ]]; then
  printf '\n== schema validation of %s record(s)\n' "${#records[@]}"
  cargo run --quiet --locked -p fzkml-qemu -- validate "${records[@]}"
else
  printf '\n== no evidence records yet\n'
fi

printf '\n== generate and compare\n'
python3 -I tools/matrix/test_matrix.py write --out "$out/test-matrix.md"
python3 -I tools/matrix/test_matrix.py check
cat "$out/test-matrix.md" >> "$summary"
