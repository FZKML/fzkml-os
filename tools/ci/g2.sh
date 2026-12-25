#!/usr/bin/env bash
# KOS-312: the emulator runs for gate G2, "two isolated user processes; one
# faults and restarts; unauthorised access fails". Runnable from a clean
# clone; docs/gates/G2.md says what counts and what is still missing.
#
#   tools/ci/g2.sh [--expect-kernel SHA256] [--keep DIR] [OUT_DIR]
#
#   --expect-kernel  fail unless the kernel built here has this SHA-256
#   --keep DIR       copy each run's record and serial log, the summaries and
#                    the digests to DIR (the tree must be clean)
#   OUT_DIR          default: target/g2
#
# 1. Build the kernel, the loaders and the services reproducibly.
# 2. Boot one image with the in-kernel suite under OVMF and SeaBIOS, and
#    require the tests that show each G2 clause by name.
# 3. Boot one image with `init`, `echo`, `crash` and `witness` on both paths.
#    `crash` faults and is restarted twice; `witness` exits with 0 only if
#    `echo` answered it all the while. Every lifecycle line is compared.
# 4. Collect the measurements the issue asks for: allocator limits,
#    scheduling progress per thread, and IPC latency.
#
# Exit codes: 0 ok, 1 a check failed, 2 usage, 3 this checkout lacks what G2
# needs (its prerequisites are not merged). Emulator results only.
set -euo pipefail

expect="" keep="" out="target/g2"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --expect-kernel | --keep)
      [[ $# -ge 2 ]] || { echo "g2.sh: $1 needs a value" >&2; exit 2; }
      if [[ "$1" == --keep ]]; then keep="$2"; else expect="$2"; fi
      shift 2 ;;
    -*) echo "g2.sh: unknown option $1" >&2; exit 2 ;;
    *) out="$1"; shift ;;
  esac
done

need=(tools/ci/repro-env.sh services/init/Cargo.toml tests/services/restart.services
  tests/services/restart.log tests/services/witness/Cargo.toml)
for f in "${need[@]}"; do
  [[ -e "$f" ]] || { echo "g2.sh: $f is missing: #170, #50 and #53 must be merged first" >&2; exit 3; }
done
if [[ -n "$keep" && -n "$(git status --porcelain)" ]]; then
  echo "g2.sh: --keep needs a clean tree, so the records name what was built" >&2
  exit 2
fi
rm -rf "$out"
mkdir -p "$out/build"
step() { printf '\n== %s\n' "$*"; }
failed=0
fail() { echo "FAILED: $*" >&2; failed=1; }

step "build"
cargo build -p fzkml-qemu -p fzkml-mkimage --locked
harness="$PWD/target/debug/fzkml-qemu"
mkimage="$PWD/target/debug/fzkml-mkimage"
# shellcheck source=/dev/null # arrives with #170
source tools/ci/repro-env.sh
export CARGO_TARGET_DIR="$PWD/target/repro"
repro_build
services=(fzkml-init fzkml-test-echo fzkml-test-crash fzkml-test-witness)
cargo build --release --target x86_64-unknown-none --locked "${services[@]/#/--package=}"
# IPC latency says little about an unoptimised kernel.
cargo build --release -p fzkml-kernel --target x86_64-unknown-none --features qemu-test --locked
b="$out/build"
# shellcheck disable=SC2154 # set by repro-env.sh
for f in "${repro_files[@]}"; do cp "$CARGO_TARGET_DIR/$f" "$b/"; done
for f in "${services[@]}"; do cp "$CARGO_TARGET_DIR/x86_64-unknown-none/release/$f" "$b/"; done
cp "$CARGO_TARGET_DIR/x86_64-unknown-none/release/fzkml-kernel" "$b/fzkml-kernel-release"
kernel="$b/fzkml-kernel"
kernel_sha="$(sha256sum "$kernel" | cut -d' ' -f1)"

printf 'fzkml test initramfs\n' > "$b/initrd.img"
image() { # image NAME KERNEL CMDLINE MKIMAGE-ARGS...
  local name="$1" k="$2" cmdline="$3"
  shift 3
  printf '%s\n' "$cmdline" > "$b/$name-cmdline.txt"
  "$mkimage" --loader-efi "$b/fzkml-boot-uefi.efi" --kernel "$k" "$@" \
    --cmdline "$b/$name-cmdline.txt" --bios-stage1 "$b/fzkml-bios-stage1" \
    --bios-stage2 "$b/fzkml-bios-stage2" --out "$b/$name.img" --manifest "$b/$name-manifest.json"
}
image suite "$kernel" "fzkml.test=ktest" --initrd "$b/initrd.img"
image latency "$b/fzkml-kernel-release" "fzkml.ktest=ipc.million-messages" --initrd "$b/initrd.img"
image restart "$kernel" "" --file "init=$b/fzkml-init" \
  --file etc/services=tests/services/restart.services --file "bin/echo=$b/fzkml-test-echo" \
  --file "bin/crash=$b/fzkml-test-crash" --file "bin/witness=$b/fzkml-test-witness" \
  --initramfs-out "$b/restart.cpio"
{
  echo "source $(git rev-parse HEAD)"
  (cd "$b" && sha256sum fzkml-kernel fzkml-kernel-release fzkml-boot-uefi.efi \
    fzkml-bios-stage1 fzkml-bios-stage2 "${services[@]}" restart.cpio ./*.img | sed 's#\./##')
} > "$out/digests.txt"
cat "$out/digests.txt"
if [[ -n "$expect" ]]; then
  if [[ "$kernel_sha" == "$expect" ]]; then
    echo "ok: the kernel has the expected digest $expect"
  else
    fail "kernel digest $kernel_sha, expected $expect"
  fi
fi

records=()
run() { # run NAME EXPECTED-OUTCOME FIRMWARE KERNEL IMAGE HARNESS-ARGS...
  local name="$1" outcome="$2" fw="$3" k="$4" img="$5" loader
  shift 5
  loader="$b/fzkml-boot-uefi.efi"
  [[ "$fw" == ovmf ]] || loader="$b/fzkml-bios-stage2"
  step "run $name (expect $outcome)"
  "$harness" run --name "$name" --expect "$outcome" --out "$out/$name" --payload kernel \
    --firmware "$fw" --disk "$b/$img.img" --artifact "kernel=$k" \
    --artifact "loader=$loader" "$@" || fail "$name: not the expected outcome"
  records+=("$out/$name/record.json")
}
# The kernel's own lines go to $said; what a program logs starts with `user: `.
said="$b/kernel-lines.txt"
kernel_lines() { tr -d '\r' < "$out/$1/serial.log" | grep -av '^user: ' > "$said" || true; }

# What each G2 clause rests on. A test that is renamed or dropped fails here.
clauses=(
  "two processes, isolated|user.isolated-and-preempted"
  "kernel pages refused|user.faults-are-reported"
  "no page writable and executable|user.wx-walk"
  "bad pointers refused|syscall.bad-pointers"
  "IPC without a capability or right refused|ipc.calls-from-ring3"
  "a revoked capability stops working|caps.revoked-while-in-use"
  "shared memory: read-only stays read-only, revoked faults|shm.shared-and-revoked"
  "threads all progress|sched.equal-threads-progress"
  "frame allocator limit|frames.exhaustion"
  "heap limit and recovery|heap.cap-and-recovery"
)
clauses_txt="$out/clauses.txt" measured="$out/measurements.txt" lifecycle="$out/lifecycle.txt"
: > "$clauses_txt" && : > "$measured" && : > "$lifecycle"
for fw in ovmf seabios; do
  run "g2-$fw-suite" pass "$fw" "$kernel" suite --artifact "initramfs=$b/initrd.img"
  kernel_lines "g2-$fw-suite"
  for c in "${clauses[@]}"; do
    if grep -qxF "fzkml-test: ktest.${c#*|} pass" "$said"; then
      echo "$fw: ${c%|*}: ${c#*|} pass" >> "$clauses_txt"
    else
      fail "$fw: ${c%|*}: ${c#*|} did not pass"
    fi
  done
  # Page fault 14, error 5: present, read, from ring 3.
  grep -q '^fzkml-user: read kernel text: cause 1 vector 14 error 0x5 ' "$said" ||
    fail "$fw: no report of the refused kernel read"
  grep -E '^(frames total=|fzkml-sched: |fzkml-user: read kernel)' "$said" |
    sed "s/^/$fw: /" >> "$measured" || true

  run "g2-$fw-restart" fail "$fw" "$kernel" restart --artifact "initramfs=$b/restart.cpio"
  log="$out/g2-$fw-restart/serial.log"
  kernel_lines "g2-$fw-restart"
  # Without `init` the machine has nothing to do, so the harness sees a
  # `fail`; the exit status of `init` is the verdict: 0 is `witness`'s.
  grep -qxF "INIT-EXIT exit 0 0x0" "$said" || fail "$fw: the restart scenario did not end well"
  ! grep -q '^fzkml-panic:' "$said" || fail "$fw: the kernel panicked"
  tr -d '\r' < "$log" | grep -a '^user: ' | sed 's/^user: //' > "$b/said.txt" || true
  sed "s/^/$fw: /" "$b/said.txt" >> "$lifecycle"
  sed -E 's/ (rip|address)=0x[0-9a-f]+/ \1=*/g' "$b/said.txt" |
    diff tests/services/restart.log - || fail "$fw: not the lifecycle events there should be"

  run "g2-$fw-latency" pass "$fw" "$b/fzkml-kernel-release" latency --timeout-secs 600 \
    --artifact "initramfs=$b/initrd.img"
  kernel_lines "g2-$fw-latency"
  grep -q '^fzkml-ipc: 1000000 calls answered, 1000000 served' "$said" ||
    fail "$fw: the million calls were not all answered"
  grep '^fzkml-ipc: ' "$said" | sed "s/^/$fw: /" >> "$measured" || true
done

step "check"
"$harness" validate "${records[@]}" || failed=1
python3 -I tools/ci/dual_boot.py --kernel-sha256 "$kernel_sha" --debug-exit 0x10 \
  --min-tests 1 --firmware ovmf,seabios "$out/g2-ovmf-suite" "$out/g2-seabios-suite" || failed=1
cat "$clauses_txt" "$lifecycle" "$measured"

if [[ "$failed" != 0 ]]; then
  echo "G2 emulator runs: FAILED" >&2
  exit 1
fi
if [[ -n "$keep" ]]; then
  mkdir -p "$keep"
  for r in "${records[@]}"; do
    d="$(dirname "$r")"
    mkdir -p "$keep/$(basename "$d")"
    cp "$r" "$d/serial.log" "$keep/$(basename "$d")/"
  done
  cp "$out"/{clauses,lifecycle,measurements,digests}.txt "$keep/"
fi
echo "G2 emulator runs: ok, kernel $kernel_sha"
