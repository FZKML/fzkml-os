#!/usr/bin/env bash
# KOS-015: generate the test matrix from evidence records and fail if the
# committed docs/hardware/test-matrix.md differs. Run by
# .github/workflows/test-matrix.yml and runnable locally.
#
#   tools/ci/test-matrix.sh [OUT_DIR]     (default: target/test-matrix)
#
# Writes OUT_DIR/result.json (lane contract, tools/ci/LANES.md): `ok`,
# `zero-evidence`, `absent-artifact`, `invalid` or `stale`. Zero evidence is
# a stated result, never a silent pass. TEST_MATRIX_MIN_RECORDS (default 0)
# turns fewer kernel records into a failure.
#
# Exit codes: 0 ok or zero-evidence; 1 invalid or stale; 3 absent-artifact.
set -euo pipefail

out="${1:-target/test-matrix}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
min="${TEST_MATRIX_MIN_RECORDS:-0}"
mkdir -p "$out"
rm -f "$out/result.json"

printf '\n== generator tests\n'
python3 -I -m unittest discover -s tools/matrix -p 'test_*.py'
python3 -I -m unittest discover -s tools/hardware -p 'test_*.py'
python3 -I -m unittest discover -s tools/multinode -p 'test_*.py'

printf '\n== lab records\n'
if ! python3 -I tools/hardware/records.py check-all evidence/lab; then
  echo '{"lane": "test-matrix", "result": "invalid", "records": 0, "invalid": ["a lab record was refused (tools/hardware/records.py)"]}' \
    > "$out/result.json"
  echo "test matrix result: invalid (lab records)"
  printf '## Test matrix\n\n**invalid**: a record under `evidence/lab` was refused.\n' >> "$summary"
  exit 1
fi

records=()
for kind in emulator physical; do
  [[ -d "evidence/$kind" ]] || continue
  while IFS= read -r -d '' f; do records+=("$f"); done \
    < <(find "evidence/$kind" -name '*.json' -print0 | sort -z)
done
if [[ ${#records[@]} -gt 0 ]]; then
  printf '\n== schema validation of %s record(s)\n' "${#records[@]}"
  if ! cargo run --quiet --locked -p fzkml-qemu -- validate "${records[@]}"; then
    printf '{"lane": "test-matrix", "result": "invalid", "records": %d, "invalid": ["schema validation failed (fzkml-qemu validate)"]}\n' \
      "${#records[@]}" > "$out/result.json"
    echo "test matrix result: invalid (schema validation)"
    printf '## Test matrix\n\n**invalid**: schema validation of %d record(s) failed.\n' "${#records[@]}" >> "$summary"
    exit 1
  fi
else
  printf '\n== no evidence records: the result will be zero-evidence\n'
fi

printf '\n== generate and compare\n'
python3 -I tools/matrix/test_matrix.py write --out "$out/test-matrix.md" || true
status=0
python3 -I tools/matrix/test_matrix.py check --result "$out/result.json" --min-records "$min" || status=$?
result="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["result"])' "$out/result.json" 2>/dev/null || echo unknown)"
{
  echo "## Test matrix: \`$result\`"
  echo
  echo '```json'
  cat "$out/result.json" 2>/dev/null || echo '{}'
  echo '```'
  echo
  [[ -f "$out/test-matrix.md" && $status -ne 3 ]] && cat "$out/test-matrix.md"
} >> "$summary"
exit "$status"
