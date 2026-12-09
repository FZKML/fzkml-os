#!/usr/bin/env bash
# KOS-012: prove that the pilot-a1 checks reject any change. For every
# imported file, flip the first, middle and last byte in a copy and expect
# `verify` to exit 1 naming that file. Then delete a file, add one, change a
# PIN constant, and forge a consistent edit (vector, manifest and SHA256SUMS
# changed together), which only `compare-upstream` can catch.
#
#   tools/ci/fixtures-negative.sh [UPSTREAM_GIT_DIR]
#
# Without UPSTREAM_GIT_DIR the forged-edit case is skipped and reported as
# skipped. Runnable locally from the repository root.
set -euo pipefail

upstream="${1:-}"
root="$(pwd)"
fixtures="$root/fixtures/pilot-a1"
tool=(python3 -I "$root/tools/fixtures/pilot_a1.py")
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

fresh() {
  rm -rf "$work/copy"
  cp -a "$fixtures" "$work/copy"
}

failed=0
cases=0
rows=()

# expect NAME TEXT COMMAND...: COMMAND must exit 1 and print TEXT.
expect() {
  local name="$1" want="$2"
  shift 2
  cases=$((cases + 1))
  local log="$work/log" code=0
  "$@" >"$log" 2>&1 || code=$?
  if [[ "$code" == 1 ]] && grep -qF -- "$want" "$log"; then
    return 0
  fi
  failed=1
  echo "FAILED: $name: exit $code, expected 1 with '$want'"
  sed 's/^/    /' "$log" | tail -5
  rows+=("| $name | **not rejected as expected** |")
}

# flip FILE OFFSET: XOR one byte with 0x01.
flip() {
  python3 -I - "$1" "$2" <<'PY'
import sys
path, off = sys.argv[1], int(sys.argv[2])
data = bytearray(open(path, "rb").read())
data[off] ^= 0x01
open(path, "wb").write(bytes(data))
PY
}

mapfile -t files < <(awk '{print $2}' "$fixtures/SHA256SUMS")
echo "== byte flips: ${#files[@]} files x 3 positions"
for rel in "${files[@]}"; do
  size="$(stat -c %s "$fixtures/$rel")"
  for off in 0 $((size / 2)) $((size - 1)); do
    fresh
    flip "$work/copy/$rel" "$off"
    expect "flip $rel@$off" "sha256 mismatch: $rel" "${tool[@]}" verify --root "$work/copy"
  done
done
flips=$cases
rows+=("| byte flips (first, middle, last byte of each of ${#files[@]} files) | $flips cases |")

echo "== structural cases"
fresh
rm "$work/copy/${files[0]}"
expect "deleted file" "missing: ${files[0]}" "${tool[@]}" verify --root "$work/copy"
rows+=("| a pinned file deleted | case run |")

fresh
echo '{}' >"$work/copy/upstream/specs/vectors/pilot-a1/extra.json"
expect "extra file" "not in SHA256SUMS: upstream/specs/vectors/pilot-a1/extra.json" "${tool[@]}" verify --root "$work/copy"
rows+=("| an unpinned file added | case run |")

fresh
sed -i 's/^relation_id=215c/relation_id=315c/' "$work/copy/PIN"
expect "PIN constant changed" "manifest relation_id is" "${tool[@]}" verify --root "$work/copy"
rows+=("| PIN relation ID changed | case run |")

# A consistent forgery: change a vector, then update the manifest's hash for
# it and SHA256SUMS for both files, so every local check passes.
forge() {
  python3 -I - "$work/copy" <<'PY'
import hashlib, json, pathlib, sys
root = pathlib.Path(sys.argv[1])
vdir = "upstream/specs/vectors/pilot-a1"
env = root / vdir / "wrong-key-002/envelope.json"
env.write_bytes(env.read_bytes().replace(b"\n", b" \n", 1))
man_path = root / vdir / "manifest.json"
man = json.loads(man_path.read_bytes())
for f in man["files"]:
    if f["path"] == "wrong-key-002/envelope.json":
        f["sha256"] = hashlib.sha256(env.read_bytes()).hexdigest()
man_path.write_text(json.dumps(man, indent=2, sort_keys=True) + "\n")
sums = root / "SHA256SUMS"
lines = []
for line in sums.read_text().splitlines():
    digest, _, rel = line.partition("  ")
    lines.append(f"{hashlib.sha256((root / rel).read_bytes()).hexdigest()}  {rel}")
sums.write_text("\n".join(lines) + "\n")
PY
}
if [[ -n "$upstream" ]]; then
  fresh
  forge
  "${tool[@]}" report --root "$work/copy" >/dev/null
  # The forgery passes every local check...
  cases=$((cases + 1))
  if ! "${tool[@]}" verify --root "$work/copy" >"$work/log" 2>&1; then
    failed=1
    echo "FAILED: forged edit: expected local verify to pass (the case is meant to need upstream)"
    tail -5 "$work/log"
  fi
  # ...and only the upstream comparison rejects it.
  expect "forged consistent edit" "differs from upstream at the pin: upstream/specs/vectors/pilot-a1/wrong-key-002/envelope.json" \
    "${tool[@]}" compare-upstream "$upstream" --root "$work/copy"
  rows+=("| consistent forgery (vector, manifest and SHA256SUMS edited together) | rejected only by compare-upstream |")
else
  rows+=("| consistent forgery | **skipped: no upstream checkout given** |")
  echo "skipped: forged consistent edit (no upstream checkout given)"
fi

{
  echo "## pilot-a1 negative cases"
  echo
  echo "| Case | Result |"
  echo "|---|---|"
  printf '%s\n' "${rows[@]}"
  echo
  echo "$cases cases run."
} >>"$summary"

if [[ "$failed" != 0 ]]; then
  echo "pilot-a1 negative cases: FAILED"
  exit 1
fi
echo "pilot-a1 negative cases: all $cases rejected as expected"
