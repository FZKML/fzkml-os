#!/usr/bin/env bash
# KOS-102: prove that the fuzz lane fails when a target crashes. Copies the
# working tree, plants a panic in the fzkml-elf target that the first bytes
# of any corpus ELF trigger, and expects os-fuzz.sh to fail, to report the
# planted panic and to keep the reproducer. Run by
# .github/workflows/os-fuzz.yml and runnable locally from the repository root.
set -euo pipefail

root="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target/fuzz-negative}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
planted="planted crash: fuzz-negative.sh"

mkdir -p "$work/tree"
git ls-files -z --cached --others --exclude-standard | xargs -0 tar -cf - | tar -xf - -C "$work/tree"

target=crates/fzkml-elf/fuzz/fuzz_targets/parse.rs
python3 -I - "$work/tree/$target" "$planted" <<'PY'
import sys
path, planted = sys.argv[1:]
src = open(path).read()
call = "    fzkml_elf::fuzz::run(data);\n"
assert src.count(call) == 1, f"{path}: expected one call to fuzz::run"
crash = f'    assert!(!data.starts_with(b"\\x7fELF"), "{planted}");\n'
open(path, "w").write(src.replace(call, crash + call))
PY

fail() {
  echo "FAILED: $1"
  tail -40 "$work/run.log"
  echo "| planted crash in \`parse\` | **$1** |" >> "$summary"
  exit 1
}

# The planted run's own summary table would read like a real failure.
if (cd "$work/tree" && GITHUB_STEP_SUMMARY=/dev/null \
    tools/ci/os-fuzz.sh 10 "$work/out" parse) > "$work/run.log" 2>&1; then
  fail "os-fuzz.sh passed on a crashing target"
fi
grep -qF -- "$planted" "$work/out/parse.log" 2>/dev/null || fail "os-fuzz.sh failed for another reason"
reproducer="$(find "$work/out/parse-artifacts" -name 'crash-*' -size +0 2>/dev/null | head -1 || true)"
[[ -n "$reproducer" ]] || fail "os-fuzz.sh kept no reproducer"

echo "ok: os-fuzz.sh failed on the planted crash and kept $(basename "$reproducer")"
{
  echo "## Fuzz lane, negative case"
  echo
  echo "| Case | Result |"
  echo "|---|---|"
  echo "| planted crash in \`parse\` | rejected, reproducer kept |"
} >> "$summary"
