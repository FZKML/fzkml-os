#!/usr/bin/env bash
# KOS-012: prove that tools/fixtures/compare_baseline.py ignores timing and
# host noise but rejects any change in what the hosted baseline found. Each
# case edits a copy of the stored baseline and states the exit code it needs:
# 0 same meaning, 1 changed, 2 unparsable. Offline; runs in well under a
# second.
#
#   tools/ci/baseline-negative.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
stored="$root/fixtures/pilot-a1/baseline/hosted-baseline.txt"
tool=(python3 -I "$root/tools/fixtures/compare_baseline.py")
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
pass=0
fail=0

# case_ NAME EXPECTED_EXIT EXPECTED_TEXT SED_SCRIPT
case_() {
  local name="$1" want="$2" text="$3" script="$4" code=0
  sed -E "$script" "$stored" > "$work/fresh.txt"
  "${tool[@]}" "$stored" "$work/fresh.txt" > "$work/out.txt" 2>&1 || code=$?
  if [[ "$code" == "$want" ]] && grep -qF -- "$text" "$work/out.txt"; then
    pass=$((pass + 1))
    printf 'ok     %-28s exit %s  %s\n' "$name" "$code" "$(tail -1 "$work/out.txt")"
  else
    fail=$((fail + 1))
    printf 'WRONG  %-28s exit %s, wanted %s with: %s\n' "$name" "$code" "$want" "$text"
    cat "$work/out.txt"
  fi
}

echo "== hosted baseline comparison: noise that must be ignored"
case_ identical 0 'same meaning' ''
case_ timing-and-host 0 'same meaning' \
  's/^started: .*/started: 2030-01-01T00:00:00Z/; s/^finished: .*/finished: 2030-01-01T00:09:59Z/;
   s/^host: .*/host: Linux 9.9 x86_64/; s/^cpu: .*/cpu: Other CPU/; s/^os: .*/os: Other OS/;
   s/finished in [0-9.]+s/finished in 7.77s/g; s/ in 1m 37s/ in 4m 02s/; s/verify_cli-[0-9a-f]+/verify_cli-0123456789abcdef/'
case_ test-order 0 'same meaning' \
  '/^test envelope_trailing_bytes_rejected /{h;d}; /^test verifier_exit_codes_are_0_3_2 /{G}'

echo "== changes that must be rejected"
case_ passed-count 1 'summary passed: 10 -> 9' 's/10 passed; 0 failed/9 passed; 1 failed/g'
case_ result-word 1 'summary result: ok -> FAILED' 's/test result: ok\./test result: FAILED./g'
case_ test-outcome 1 'test envelope_oversized_rejected: ok -> FAILED' \
  's/^test envelope_oversized_rejected \.\.\. ok/test envelope_oversized_rejected ... FAILED/'
case_ test-removed 1 'test envelope_oversized_rejected: ok -> absent' \
  '/^test envelope_oversized_rejected /d; s/^running 11 tests/running 10 tests/; s/10 passed/9 passed/g'
case_ test-renamed 1 'test envelope_oversized_rejected: ok -> absent' \
  's/^test envelope_oversized_rejected /test envelope_oversize_rejected /'
case_ ignored-now-runs 1 'test generate_pilot_a1_vectors: ignored -> ok' \
  's/^test generate_pilot_a1_vectors \.\.\. ignored/test generate_pilot_a1_vectors ... ok/'
case_ running-count 1 'running test count' 's/^running 11 tests/running 12 tests/'
case_ commit 1 'commit:' 's/^commit: [0-9a-f]+/commit: 0000000000000000000000000000000000000000/'
case_ toolchain 1 'rustc:' 's/^rustc: rustc 1\.[0-9]+\.[0-9]+/rustc: rustc 1.99.0/'
case_ command 1 'command:' 's/^command: (.*)/command: \1 --ignored/'
case_ exit-code 1 'exit code:' 's/^exit code: 0/exit code: 101/'
case_ dirty-tree 1 'tree clean:' 's/^tree clean: yes/tree clean: no/'

echo "== input that must be refused as unparsable"
case_ no-summary 2 'summary: test result' '/^summary: /d'
case_ truncated-output 2 'no `running N tests`' '/^# Test output/,$d; $a # Test output (truncated)'
case_ missing-header-key 2 'header lacks rustc' '/^rustc: /d'

echo "hosted-baseline comparison cases: $pass as expected, $fail not"
{
  echo "- hosted-baseline comparison: $pass cases as expected, $fail not (\`tools/ci/baseline-negative.sh\`)"
} >> "$summary"
[[ $fail -eq 0 ]]
