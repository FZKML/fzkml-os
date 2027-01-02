#!/usr/bin/env bash
# KOS-113: the emulator runs for gate G1, "identical kernel hash through dual
# boot". Runnable from a clean clone; see evidence/emulator/g1/README.md for
# the instructions and the recorded digests.
#
#   tools/ci/g1.sh [--expect-kernel SHA256] [--keep DIR] [OUT_DIR]
#
#   --expect-kernel  fail unless the kernel built here has this SHA-256
#   --keep DIR       copy each run's record and serial log to DIR/<run>/, the
#                    BootInfo dumps and report to DIR/bootinfo/, and the
#                    digests to DIR/digests.txt (the tree must be clean)
#   OUT_DIR          default: target/g1
#
# 1. Build the kernel and both loaders reproducibly (repro-env.sh).
# 2. Boot one image under OVMF and SeaBIOS: the in-kernel suite (frame
#    allocator, timer and the rest), then a page fault three calls deep, for
#    the diagnostics after handoff.
# 3. Boot the kernel with three incompatible BootInfos; it must refuse each.
# 4. Check both suite boots: the same image, kernel digest and source
#    revision, every boot milestone in order, all tests passed, and no
#    BootInfo difference that ADR 0003 does not expect.
#
# Emulator results only. Nothing here is a hardware result.
set -euo pipefail

expect="" keep="" out="target/g1"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --expect-kernel) expect="$2"; shift 2 ;;
    --keep) keep="$2"; shift 2 ;;
    -*) echo "g1.sh: unknown option $1" >&2; exit 2 ;;
    *) out="$1"; shift ;;
  esac
done
if [[ -n "$keep" && -n "$(git status --porcelain)" ]]; then
  echo "g1.sh: --keep needs a clean tree, so the records name what was built" >&2
  exit 2
fi
rm -rf "$out"
mkdir -p "$out/build"
step() { printf '\n== %s\n' "$*"; }

step "build"
cargo build -p fzkml-qemu -p fzkml-mkimage --locked
# shellcheck source=tools/ci/repro-env.sh
source tools/ci/repro-env.sh
export CARGO_TARGET_DIR="$PWD/target/repro"
repro_build
b="$out/build"
for f in "${repro_files[@]}"; do cp "$CARGO_TARGET_DIR/$f" "$b/"; done
kernel="$b/fzkml-kernel"
kernel_sha="$(sha256sum "$kernel" | cut -d' ' -f1)"
{
  echo "source $(git rev-parse HEAD)"
  (cd "$b" && sha256sum fzkml-kernel fzkml-boot-uefi.efi fzkml-bios-stage1 fzkml-bios-stage2)
} > "$out/digests.txt"

printf 'fzkml test initramfs\n' > "$b/initrd.img"
image() { # image NAME CMDLINE
  printf '%s\n' "$2" > "$b/$1-cmdline.txt"
  target/debug/fzkml-mkimage --loader-efi "$b/fzkml-boot-uefi.efi" --kernel "$kernel" \
    --initrd "$b/initrd.img" --cmdline "$b/$1-cmdline.txt" \
    --bios-stage1 "$b/fzkml-bios-stage1" --bios-stage2 "$b/fzkml-bios-stage2" \
    --out "$b/$1.img" --manifest "$b/$1-manifest.json"
}
image suite "fzkml.test=ktest"
image diagnostics "fzkml.ktest=diag.nested-fault-backtrace"
echo "$(sha256sum "$b/suite.img" | cut -d' ' -f1)  suite.img" >> "$out/digests.txt"
cat "$out/digests.txt"
# The loaders always write a valid BootInfo, so the incompatible ones come
# from the test stub, which enters the same kernel.
for fault in magic version overlap; do
  FZKML_STUB_KERNEL="$PWD/$kernel" FZKML_STUB_CMDLINE="fzkml.test=banner" \
    FZKML_STUB_INITRD="$PWD/$b/initrd.img" FZKML_STUB_CORRUPT="$fault" \
    cargo build -q -p fzkml-test-stub-boot --target x86_64-unknown-uefi --locked
  cp "$CARGO_TARGET_DIR/x86_64-unknown-uefi/debug/fzkml-test-stub-boot.efi" "$b/reject-$fault.efi"
done

failed=0
if [[ -n "$expect" ]]; then
  if [[ "$kernel_sha" == "$expect" ]]; then
    echo "ok: the kernel has the expected digest $expect"
  else
    echo "FAILED: kernel digest $kernel_sha, expected $expect" >&2
    failed=1
  fi
fi

records=()
run() { # run NAME EXPECTED-OUTCOME SERIAL-LINE FIRMWARE HARNESS-ARGS...
  local name="$1" outcome="$2" line="$3" fw="$4"
  shift 4
  step "run $name (expect $outcome)"
  target/debug/fzkml-qemu run --name "$name" --expect "$outcome" --out "$out/$name" \
    --payload kernel --firmware "$fw" --artifact "kernel=$kernel" "$@" || failed=1
  if ! grep -qF -- "$line" "$out/$name/serial.log"; then
    echo "$name: serial log lacks: $line" >&2
    failed=1
  fi
  records+=("$out/$name/record.json")
}
for fw in ovmf seabios; do
  loader="$b/fzkml-boot-uefi.efi"
  [[ "$fw" == ovmf ]] || loader="$b/fzkml-bios-stage2"
  run "g1-$fw-suite" pass " passed, 0 failed" "$fw" \
    --disk "$b/suite.img" --artifact "loader=$loader"
  run "g1-$fw-diagnostics" pass "fzkml-backtrace: #" "$fw" \
    --disk "$b/diagnostics.img" --artifact "loader=$loader"
done
run g1-reject-magic fail "BOOTINFO-REJECT 2 BadMagic" ovmf --efi-app "$b/reject-magic.efi"
run g1-reject-version fail "BOOTINFO-REJECT 3 UnsupportedVersion" ovmf --efi-app "$b/reject-version.efi"
run g1-reject-overlap fail "BOOTINFO-REJECT 13 MemoryMapOverlap" ovmf --efi-app "$b/reject-overlap.efi"

step "check"
target/debug/fzkml-qemu validate "${records[@]}" || failed=1
for fw in ovmf seabios; do
  log="$out/g1-$fw-suite/serial.log"
  python3 -I tools/ci/milestones.py --firmware "$fw" --kernel-sha256 "$kernel_sha" "$log" || failed=1
  for test in frames.exhaustion clock.calibrated timer.tick-rate; do
    grep -qF -- "fzkml-test: ktest.$test pass" "$log" || { echo "$fw: $test did not pass" >&2; failed=1; }
  done
done
python3 -I tools/ci/dual_boot.py --kernel-sha256 "$kernel_sha" --debug-exit 0x10 \
  --min-tests 1 --firmware ovmf,seabios "$out/g1-ovmf-suite" "$out/g1-seabios-suite" || failed=1
# Every BootInfo difference must be one ADR 0003 expects (KOS-110).
python3 -I tools/ci/bootinfo_diff.py --out "$out/bootinfo" \
  "$out/g1-ovmf-suite/serial.log" "$out/g1-seabios-suite/serial.log" || failed=1

if [[ "$failed" != 0 ]]; then
  echo "G1 emulator runs: FAILED" >&2
  exit 1
fi
if [[ -n "$keep" ]]; then
  for r in "${records[@]}"; do
    run_dir="$(dirname "$r")"
    mkdir -p "$keep/$(basename "$run_dir")"
    cp "$r" "$run_dir/serial.log" "$keep/$(basename "$run_dir")/"
  done
  mkdir -p "$keep/bootinfo"
  cp "$out/bootinfo/"{uefi,bios,report}.txt "$keep/bootinfo/"
  cp "$out/digests.txt" "$keep/digests.txt"
fi
echo "G1 emulator runs: ok, kernel $kernel_sha"
