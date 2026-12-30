#!/usr/bin/env bash
# KOS-202: the kernel test checks. Run by .github/workflows/os-kernel.yml
# and runnable locally from the repository root once the QEMU packages
# (`cargo run -p fzkml-qemu -- apt-packages`) and the pinned nightly with
# Miri are installed.
#
#   tools/ci/os-kernel.sh [OUT_DIR]        (default: target/os-kernel)
#
# 1. Host unit tests of the workspace.
# 2. Miri, under the nightly the dependency ledger pins, on the
#    host-testable crates the kernel and loaders link. Their unit, fixture
#    and corpus tests run; the property and fuzz-smoke tests, too slow
#    under Miri, run natively in step 1.
# 3. The in-kernel test suite (kernel/src/ktest.rs) on both boot paths:
#    one disk image with both loaders, booted under OVMF and SeaBIOS.
#    Tests that must panic or fault run in boots of their own, and one
#    boot runs a test that fails on purpose: it must fail and name the
#    test. The suite also runs on a CPU model with SMEP, SMAP and UMIP,
#    which QEMU's default model lacks (KOS-204, ADR 0006).
#    The failing test is booted once more as if it should pass: the harness
#    must then exit 1, which is what turns this script and the workflow red.
# 4. The BootInfo the two paths handed over differs only as ADR 0003 expects
#    (KOS-110): both dumps and the report go to OUT_DIR/bootinfo. The same
#    check runs with little memory and with memory above 4 GiB.
# 5. The nested-fault backtraces symbolise (KOS-210), and the measured
#    timer rate is collected into OUT_DIR/timer-rate.txt (KOS-206), and the
#    threads' progress into OUT_DIR/sched-progress.txt (KOS-209), and the user
#    programs' fault reports into OUT_DIR/user-faults.txt (KOS-303) and what
#    their system calls returned into OUT_DIR/syscalls.txt (KOS-304),
#    and their capability calls into OUT_DIR/capabilities.txt (KOS-305),
#    and IPC results and latencies into OUT_DIR/ipc-latency.txt (KOS-306),
#    and what shared memory did into OUT_DIR/shared-memory.txt (KOS-307),
#    and how long a log record takes into OUT_DIR/log-latency.txt (KOS-309).
# 6. `init` started from an initramfs on both boot paths, and the initramfs
#    images the kernel must reject, into OUT_DIR/init.txt (KOS-308). One
#    `init` starts services on fzkml-runtime (KOS-309), whose log lines go to
#    OUT_DIR/runtime.txt, and the real one supervises services (KOS-310),
#    whose lifecycle events go to OUT_DIR/lifecycle.txt.
# 7. `entropy_get` without a source, with `RDRAND`, with `RDSEED` and in the
#    test configuration, into OUT_DIR/entropy.txt (KOS-311).
#
# Evidence records and serial logs go to OUT_DIR. The script fails if any
# case differs from its expectation or a record fails validation.
set -euo pipefail

out="${1:-target/os-kernel}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
rm -rf "$out"
mkdir -p "$out/inputs"

step() { printf '\n== %s\n' "$*"; }
tool() { cargo run -q -p fzkml-deps-ledger --locked -- tool-version "$1"; }

step "host unit tests"
cargo test --workspace --locked

nightly="$(tool rust-nightly)"
step "Miri ($nightly) on host-testable crates"
rustup toolchain install "$nightly" --profile minimal --component miri,rust-src
# The fixture and corpus tests read their files from disk.
MIRIFLAGS="-Zmiri-disable-isolation" cargo "+$nightly" miri test --locked \
  -p fzkml-boot-info --lib --test vectors
MIRIFLAGS="-Zmiri-disable-isolation" cargo "+$nightly" miri test --locked \
  -p fzkml-elf --test corpus
# The frame allocator's worked examples (KOS-203); its property tests run
# natively in step 1.
cargo "+$nightly" miri test --locked -p fzkml-memory --test examples
cargo "+$nightly" miri test --locked -p fzkml-allocator --test heap -- --skip random_operations
cargo "+$nightly" miri test --locked -p fzkml-sched --test policy -- --skip random_operations
cargo "+$nightly" miri test --locked -p fzkml-syscall --test dispatch -- --skip fuzz_corpus
cargo "+$nightly" miri test --locked -p fzkml-cap --test model -- --skip exhaustively
cargo "+$nightly" miri test --locked -p fzkml-ipc --test model
cargo "+$nightly" miri test --locked -p fzkml-maps --test model
cargo "+$nightly" miri test --locked -p fzkml-supervise --test supervise
cargo "+$nightly" miri test --locked -p fzkml-entropy
cargo "+$nightly" miri test --locked -p fzkml-klog
cargo "+$nightly" miri test --locked -p fzkml-cpio --test archive -- --skip fuzz_target
cargo "+$nightly" miri test --locked -p fzkml-paging --test model -- --skip random_operations
MIRIFLAGS="-Zmiri-disable-isolation" cargo "+$nightly" miri test --locked -p fzkml-acpi --lib --test tables -- --skip fuzz_target

step "build the kernel, both loaders and the test images"
FZKML_SOURCE_REV="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
export FZKML_SOURCE_REV
cargo build -p fzkml-qemu -p fzkml-mkimage -p fzkml-symbolize --locked
cargo build -p fzkml-kernel --target x86_64-unknown-none --features qemu-test --locked
cargo build -p fzkml-boot-uefi --target x86_64-unknown-uefi --features qemu-test --locked
cargo build -p fzkml-boot-bios --target x86_64-unknown-none --features qemu-test --locked
harness=target/debug/fzkml-qemu
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
kernel="$work/kernel.elf"
cp target/x86_64-unknown-none/debug/fzkml-kernel "$kernel"
# The UEFI loader reads the whole file into one block. With debug data the
# kernel can be larger than the largest block OVMF leaves free of 64 MiB, so
# the BootInfo boots at other memory sizes use a copy without it.
small_kernel="$work/kernel-nodebug.elf"
objcopy --strip-debug "$kernel" "$small_kernel"
loader=target/x86_64-unknown-uefi/debug/fzkml-boot-uefi.efi
stage2=target/x86_64-unknown-none/debug/fzkml-bios-stage2
printf 'fzkml test initramfs\n' > "$work/initrd.img"
# image | command line
images=(
  "suite|fzkml.test=ktest"
  "should-panic|fzkml.ktest=selftest.should-panic"
  "double-fault|fzkml.ktest=cpu.stack-overflow-double-fault"
  "read-only|fzkml.ktest=cpu.write-read-only-faults"
  "lock-held|fzkml.ktest=sync.lock-held-across-switch"
  "backtrace|fzkml.ktest=diag.nested-fault-backtrace"
  "guard-page|fzkml.ktest=vm.guard-page-faults"
  "write-text|fzkml.ktest=vm.write-text-faults"
  "exec-data|fzkml.ktest=vm.exec-data-faults"
  "heap-overrun|fzkml.ktest=heap.overrun-faults"
  "heap-oom|fzkml.ktest=heap.box-out-of-memory-panics"
  "heap-irq|fzkml.ktest=heap.alloc-in-handler-panics"
  "sched-spawn-irq|fzkml.ktest=sched.spawn-in-handler-panics"
  "sched-block-irq|fzkml.ktest=sched.block-in-handler-panics"
  "sched-overflow|fzkml.ktest=sched.thread-stack-overflow"
  "log-panic|fzkml.ktest=log.panic-in-a-record"
  "selftest-fail|fzkml.ktest=selftest.fail"
  "bootinfo|fzkml.ktest=boot-info.dump"
)
for i in "${images[@]}"; do
  IFS='|' read -r image cmdline <<<"$i"
  printf '%s\n' "$cmdline" > "$work/$image-cmdline.txt"
  k="$kernel"
  if [[ "$image" == bootinfo ]]; then k="$small_kernel"; fi
  target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$k" \
    --initrd "$work/initrd.img" --cmdline "$work/$image-cmdline.txt" \
    --bios-stage1 target/x86_64-unknown-none/debug/fzkml-bios-stage1 \
    --bios-stage2 "$stage2" \
    --out "$work/$image.img" --manifest "$out/inputs/$image-manifest.json"
done

# QEMU's default model plus the three optional protection features.
protected_cpu="qemu64,+smep,+smap,+umip"
# name | expected outcome | line the serial log must contain | image | CPU
# model (empty: QEMU's default)
cases=()
for fw in ovmf seabios; do
  cases+=(
    "$fw-ktest-suite|pass| passed, 0 failed|suite"
    "$fw-ktest-protection|pass|cpu: nx on wp on smep on smap on umip on|suite|$protected_cpu"
    "$fw-ktest-should-panic|pass|fzkml-test: ktest.selftest.should-panic pass|should-panic"
    "$fw-ktest-double-fault|pass|fzkml-test: ktest.cpu.stack-overflow-double-fault pass|double-fault"
    "$fw-ktest-read-only|pass|fzkml-test: ktest.cpu.write-read-only-faults pass|read-only"
    "$fw-ktest-lock-held|pass|ktest: sync.lock-held-across-switch panicked as expected: 1 spinlock guard(s) held across a context switch|lock-held"
    "$fw-ktest-backtrace|pass|fzkml-test: ktest.diag.nested-fault-backtrace pass|backtrace"
    "$fw-ktest-guard-page|pass|fzkml-test: ktest.vm.guard-page-faults pass|guard-page"
    "$fw-ktest-write-text|pass|fzkml-test: ktest.vm.write-text-faults pass|write-text"
    "$fw-ktest-exec-data|pass|fzkml-test: ktest.vm.exec-data-faults pass|exec-data"
    "$fw-ktest-heap-overrun|pass|fzkml-test: ktest.heap.overrun-faults pass|heap-overrun"
    "$fw-ktest-heap-oom|pass|panicked as expected: memory allocation of|heap-oom"
    "$fw-ktest-heap-irq|pass|panicked as expected: heap allocation in interrupt context (ADR 0006)|heap-irq"
    "$fw-ktest-sched-spawn-irq|pass|panicked as expected: thread creation in interrupt context (ADR 0006)|sched-spawn-irq"
    "$fw-ktest-sched-block-irq|pass|panicked as expected: blocking in interrupt context (ADR 0006)|sched-block-irq"
    "$fw-ktest-sched-overflow|pass|fzkml-test: ktest.sched.thread-stack-overflow pass|sched-overflow"
    "$fw-ktest-log-panic|pass|log.panic-in-a-record panicked as expected: in the middle of a record|log-panic"
    "$fw-ktest-selftest-fail|fail|fzkml-test: ktest.selftest.fail fail|selftest-fail"
  )
done

# kernel_says LOG TEXT: whether TEXT is in the serial log, other than in what
# a program wrote (ADR 0008, "Kernel log and console").
kernel_says() {
  grep -qF -- "$2" <<<"$(grep -av '^user: ' "$1")"
}

failed=0
records=()
for c in "${cases[@]}"; do
  IFS='|' read -r name expect diagnostic image cpu <<<"$c"
  fw="${name%%-*}"
  l="$loader"
  [[ "$fw" == seabios ]] && l="$stage2"
  step "run $name (expect $expect)"
  if ! "$harness" run --name "$name" --expect "$expect" --out "$out/$name" \
      --payload kernel --firmware "$fw" --disk "$work/$image.img" \
      --artifact "kernel=$kernel" --artifact "loader=$l" ${cpu:+--cpu "$cpu"}; then
    failed=1
  fi
  if ! kernel_says "$out/$name/serial.log" "$diagnostic"; then
    echo "$name: serial log lacks: $diagnostic" >&2
    failed=1
  fi
  if [[ "$expect" == pass ]] && kernel_says "$out/$name/serial.log" "fzkml-panic:"; then
    echo "$name: panic marker in a positive case" >&2
    failed=1
  fi
  records+=("$out/$name/record.json")
done

step "a failing test turns the run red (KOS-202)"
# The case above expects selftest.fail to fail. Expecting it to pass, as an
# ordinary test is, must make the harness exit 1 and name the test.
red="$out/red"
status=0
"$harness" run --name red-selftest-fail --expect pass --out "$red" --payload kernel \
  --firmware seabios --disk "$work/selftest-fail.img" \
  --artifact "kernel=$kernel" --artifact "loader=$stage2" || status=$?
if [[ "$status" != 1 ]]; then
  echo "red-selftest-fail: harness exited $status, not 1, for a failing test" >&2
  failed=1
elif ! grep -qF -- "fzkml-test: ktest.selftest.fail fail" "$red/serial.log"; then
  echo "red-selftest-fail: the log does not name the failing test" >&2
  failed=1
else
  echo "a failing test makes the harness exit 1 and is named in the log"
fi

step "a million IPC round trips (KOS-306)"
# With an optimised kernel: latencies of the other would say little, and the
# run would take ten times as long. The loaders are the ones built above.
cargo build --release -p fzkml-kernel --target x86_64-unknown-none --features qemu-test --locked
fast="$work/kernel-release.elf"
cp target/x86_64-unknown-none/release/fzkml-kernel "$fast"
printf 'fzkml.ktest=ipc.million-messages\n' > "$work/ipc-cmdline.txt"
target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$fast" \
  --initrd "$work/initrd.img" --cmdline "$work/ipc-cmdline.txt" \
  --bios-stage1 target/x86_64-unknown-none/debug/fzkml-bios-stage1 \
  --bios-stage2 "$stage2" \
  --out "$work/ipc.img" --manifest "$out/inputs/ipc-manifest.json"
ipc="$out/ipc-latency.txt"
: > "$ipc"
for fw in ovmf seabios; do
  name="$fw-ktest-ipc-million"
  l="$loader"
  [[ "$fw" == seabios ]] && l="$stage2"
  "$harness" run --name "$name" --expect pass --out "$out/$name" \
    --timeout-secs 600 --payload kernel --firmware "$fw" --disk "$work/ipc.img" \
    --artifact "kernel=$fast" --artifact "loader=$l" || failed=1
  log="$out/$name/serial.log"
  if ! grep -q '^fzkml-ipc: 1000000 calls answered, 1000000 served' "$log"; then
    echo "$name: the million messages did not all arrive" >&2
    failed=1
  fi
  # What unblocks a client is in the suite's log.
  grep -h '^fzkml-ipc: ' "$out/$fw-ktest-suite/serial.log" "$log" | sed "s/^/$fw: /" >> "$ipc" || true
  records+=("$out/$name/record.json")
done
cat "$ipc"

step "init from the initramfs (KOS-308)"
# image | line the serial log must contain | command line | mkimage arguments
# The test init checks what ADR 0008 promises it and exits with 42.
cargo build --release -p fzkml-test-stub-init --target x86_64-unknown-none --locked
init=target/x86_64-unknown-none/release/fzkml-test-stub-init
elves=crates/fzkml-elf/tests/corpus
# An `init` on fzkml-runtime that starts other processes (KOS-309). It exits
# with 777 if they all end as they should. Then the real one (KOS-310): with
# 0 if a crashing service comes back as often as it may and its peer answers
# all the while, with 0 if the verify protocol holds though a client faults on
# memory that was taken from it (KOS-315), with 0 if files are opened, shared and
# closed as they should be (KOS-407), with 0 if a model computes what the reference
# did and keeps to its limits (KOS-605), and with 227 if it refuses the manifest.
cargo build --release -p fzkml-test-hello -p fzkml-test-echo \
  -p fzkml-test-runtime-init -p fzkml-init -p fzkml-test-crash \
  -p fzkml-test-witness -p fzkml-test-verify-client \
  -p fzkml-test-verify-late -p fzkml-test-verify-stub -p fzkml-vfsd \
  -p fzkml-test-files-client -p fzkml-model-runtime -p fzkml-test-model-client \
  --target x86_64-unknown-none --locked
real_init=target/x86_64-unknown-none/release/fzkml-init
services=target/x86_64-unknown-none/release/fzkml-test
# What `vfs` serves: an archive like the initramfs, which mkimage writes too.
printf '\n' > "$work/files-cmdline.txt"
target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$kernel" \
  --file etc/long=README.md --file etc/short=.gitattributes \
  --initramfs-out "$work/files.cpio" --cmdline "$work/files-cmdline.txt" \
  --out "$work/files.img" --manifest "$work/files-manifest.json"
glyphs=crates/fzkml-graph/tests/vectors/glyphs-v0
target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$kernel" \
  --file "models/glyphs-v0.fzmodel=$glyphs.fzmodel" --file etc/secret=.gitattributes \
  --initramfs-out "$work/models.cpio" --cmdline "$work/files-cmdline.txt" \
  --out "$work/files.img" --manifest "$work/files-manifest.json"
boots=(
  "good|INIT-EXIT exit 42 0x0|console=ttyS0|--file init=$init --file etc/motd=README.md"
  "junk-behind|INIT-EXIT exit 42 0x0||--file init=$init"
  "runtime|INIT-EXIT exit 777 0x0||--file init=$services-runtime-init --file echo=$services-echo --file hello=$services-hello"
  "restart|INIT-EXIT exit 0 0x0||--file init=$real_init --file etc/services=tests/services/restart.services --file bin/echo=$services-echo --file bin/crash=$services-crash --file bin/witness=$services-witness"
  "verify|INIT-EXIT exit 0 0x0||--file init=$real_init --file etc/services=tests/services/verify.services --file bin/stub=$services-verify-stub --file bin/client=$services-verify-client --file bin/late=$services-verify-late"
  "files|INIT-EXIT exit 0 0x0||--file init=$real_init --file etc/services=tests/services/files.services --file bin/vfs=target/x86_64-unknown-none/release/fzkml-vfsd --file bin/client=$services-files-client --file files.cpio=$work/files.cpio --file etc/files=tests/services/files.grants --file etc/long=README.md"
  "models|INIT-EXIT exit 0 0x0||--file init=$real_init --file etc/services=tests/services/models.services --file bin/vfs=target/x86_64-unknown-none/release/fzkml-vfsd --file bin/models=target/x86_64-unknown-none/release/fzkml-model-runtime --file bin/client=$services-model-client --file models.cpio=$work/models.cpio --file etc/files=tests/services/models.grants --file etc/models=tests/services/models.list --file etc/cases=$glyphs.txt"
  "bad-services|INIT-EXIT exit 227 0x0||--file init=$real_init --file etc/services=tests/services/restart.log"
  "log|INIT-EXIT exit 42 0x0|init=log|--file init=$init"
  "null|INIT-EXIT exception 14 0x4|init=null|--file init=$init"
  "guard|INIT-EXIT exception 14 0x4|init=guard|--file init=$init"
  "start-info|INIT-EXIT exception 14 0x4|init=start|--file init=$init"
  "text|INIT-EXIT exception 14 0x4|init=text|--file init=$init"
  "wx|FZKML-KERNEL-ERROR init: ELF-REJECT 18 WritableAndExecutable||--file init=$elves/bad-18-process-rwx.elf"
  "tls|FZKML-KERNEL-ERROR init: ELF-REJECT 21 ThreadLocalStorage||--file init=$elves/bad-21-tls.elf"
  "kernel-half|FZKML-KERNEL-ERROR init: ELF-REJECT 15 SegmentOutsideWindow||--file init=$elves/valid-kernel.elf"
  "not-elf|FZKML-KERNEL-ERROR init: ELF-REJECT 3 BadMagic||--file init=README.md"
  "missing|FZKML-KERNEL-ERROR init: initramfs: it has no file init||--file other=$init"
  "cut-off|FZKML-KERNEL-ERROR init: initramfs: Truncated||--initrd $work/cut-off.cpio"
)
started="$out/init.txt"
: > "$started"
for b in "${boots[@]}"; do
  IFS='|' read -r image line cmdline args <<<"$b"
  printf '%s\n' "$cmdline" > "$work/init-cmdline.txt"
  read -ra args <<<"$args"
  archive="$work/$image.cpio"
  [[ "${args[0]}" == --file ]] && args+=(--initramfs-out "$archive")
  target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$kernel" \
    "${args[@]}" --cmdline "$work/init-cmdline.txt" \
    --bios-stage1 target/x86_64-unknown-none/debug/fzkml-bios-stage1 \
    --bios-stage2 "$stage2" \
    --out "$work/init.img" --manifest "$out/inputs/init-$image-manifest.json"
  # The BIOS loader reads whole sectors, so this reaches memory behind the
  # archive. The kernel must clear it before `init` sees that page.
  if [[ "$image" == junk-behind ]]; then
    python3 -I - "$out/inputs/init-$image-manifest.json" "$work/init.img" <<'PY'
import json, sys
files = json.load(open(sys.argv[1]))["files"]
f = next(f for f in files if f["path"].endswith("INITRD.IMG"))
slack = -f["bytes"] % 512
assert slack, "the archive ends with its sector"
with open(sys.argv[2], "r+b") as disk:
    disk.seek(f["first_lba"] * 512 + f["bytes"])
    disk.write(b"J" * slack)
PY
  fi
  # The last image is the first one's archive without its end.
  [[ "$image" == good ]] && head -c 4096 "$archive" > "$work/cut-off.cpio"
  sha="$(sha256sum "$archive" | cut -d' ' -f1)"
  for fw in ovmf seabios; do
    name="$fw-init-$image"
    l="$loader"
    [[ "$fw" == seabios ]] && l="$stage2"
    # Without `init` there is nothing to do: every one of these ends the run
    # with the failure value.
    "$harness" run --name "$name" --expect fail --out "$out/$name" \
      --payload kernel --firmware "$fw" --disk "$work/init.img" \
      --artifact "kernel=$kernel" --artifact "loader=$l" \
      --artifact "initramfs=$archive" || failed=1
    log="$out/$name/serial.log"
    # What the kernel loaded is what mkimage made and the record names.
    for want in "initramfs: sha256 $sha" "$line"; do
      if ! kernel_says "$log" "$want"; then
        echo "$name: serial log lacks: $want" >&2
        failed=1
      fi
    done
    if kernel_says "$log" "fzkml-panic:"; then
      echo "$name: the kernel panicked" >&2
      failed=1
    fi
    # This `init` logs what looks like a test result and a panic.
    if [[ "$image" == good ]] && ! { grep -q '^user: .*fzkml-test: forged pass' "$log" &&
      python3 -I - "$out/$name/record.json" <<'PY'
import json, sys
record = json.load(open(sys.argv[1]))
sys.exit(bool(record["tests"]) or record["panic"]["detected"])
PY
    }; then
      echo "$name: the program's own lines are missing, or in the record" >&2
      failed=1
    fi
    # What `init` wrote: every event, in order. Addresses depend on the build. What
    # other services wrote comes behind it, because the kernel may switch between
    # them and `init` at any time.
    if [[ "$image" == restart || "$image" == verify || "$image" == files || "$image" == models || "$image" == bad-services ]]; then
      grep -a '^user: ' "$log" | tr -d '\r' | sed 's/^user: //' > "$work/all.txt" || true
      { grep '^FZKML-INIT' "$work/all.txt"; grep -v '^FZKML-INIT' "$work/all.txt"; } > "$work/said.txt" || true
      sed "s/^/$fw $image: /" "$work/said.txt" >> "$out/lifecycle.txt"
      if ! sed -E 's/ (rip|address)=0x[0-9a-f]+/ \1=*/g' "$work/said.txt" |
        diff "tests/services/$image.log" -; then
        echo "$name: not the lifecycle events there should be" >&2
        failed=1
      fi
    fi
    # What the services wrote: `echo` once, and the `hello` that panics.
    if [[ "$image" == runtime ]]; then
      grep -a '^user: ' "$log" | tr -d '\r' > "$work/said.txt" || true
      sed "s/^/$fw: /" "$work/said.txt" >> "$out/runtime.txt"
      if [[ "$(grep -cx 'user: echo: ready' "$work/said.txt")" != 1 ||
        "$(grep -c '^user: panic: .*memory allocation of 524288 bytes failed' "$work/said.txt")" != 1 ||
        "$(wc -l < "$work/said.txt")" != 2 ]]; then
        echo "$name: not the log lines the services should write" >&2
        failed=1
      fi
    fi
    grep -hE '^(initramfs: sha256|init: |INIT-EXIT|FZKML-KERNEL-ERROR)' "$log" |
      sed "s/^/$fw $image: /" >> "$started" || true
    records+=("$out/$name/record.json")
  done
done
cat "$started"

step "entropy (KOS-311)"
# image | kernel | CPU | what the test init found, 200 + the state (ADR 0008) |
# state and sources. SeaBIOS has no seed to give. OVMF has, with --rng.
cp "$kernel" "$work/kernel-usual.elf"
CARGO_TARGET_DIR=target/deterministic cargo build -p fzkml-kernel \
  --target x86_64-unknown-none --features deterministic-entropy --locked
cp target/deterministic/x86_64-unknown-none/debug/fzkml-kernel "$work/kernel-deterministic.elf"
runs=(
  "masked|usual|qemu64,-rdrand,-rdseed|202|Unavailable none"
  "rdrand|usual|qemu64,+rdrand,-rdseed|201|Ready rdrand"
  "rdseed|usual|qemu64,+rdrand,+rdseed|201|Ready rdseed"
  "firmware|usual|qemu64,-rdrand,-rdseed|201|Ready firmware"
  "deterministic|deterministic|qemu64,+rdrand,+rdseed|203|TestDeterministic fixed-seed"
)
printf 'init=entropy\n' > "$work/entropy-cmdline.txt"
entropy="$out/entropy.txt"
: > "$entropy"
marker="DETERMINISTIC TEST ENTROPY, NOT FOR KEYS"
for r in "${runs[@]}"; do
  IFS='|' read -r image build cpu status want <<<"$r"
  k="$work/kernel-$build.elf"
  target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$k" \
    --file init="$init" --cmdline "$work/entropy-cmdline.txt" \
    --bios-stage1 target/x86_64-unknown-none/debug/fzkml-bios-stage1 \
    --bios-stage2 "$stage2" \
    --out "$work/entropy.img" --manifest "$out/inputs/entropy-$image-manifest.json"
  for fw in ovmf seabios; do
    rng=none
    if [[ "$image" == firmware ]]; then
      [[ "$fw" == ovmf ]] || continue
      rng=virtio
    fi
    name="$fw-entropy-$image"
    l="$loader"
    [[ "$fw" == seabios ]] && l="$stage2"
    "$harness" run --name "$name" --expect fail --out "$out/$name" --cpu "$cpu" --rng "$rng" \
      --payload kernel --firmware "$fw" --disk "$work/entropy.img" \
      --artifact "kernel=$k" --artifact "loader=$l" || failed=1
    log="$out/$name/serial.log"
    if ! grep -qx "INIT-EXIT exit $status 0x0" <(tr -d '\r' < "$log"); then
      echo "$name: init did not exit with $status" >&2
      failed=1
    fi
    # The banner says it if, and only if, it is the test configuration.
    banner=usual
    grep -q "^FZKML kernel .*$marker" "$log" && banner=deterministic
    if [[ "$banner" != "$build" ]]; then
      echo "$name: wrong banner" >&2
      failed=1
    fi
    got="$(python3 -I -c 'import json, sys
e = json.load(open(sys.argv[1])).get("entropy", {})
print(e.get("state"), e.get("sources"))' "$out/$name/record.json")"
    if [[ "$got" != "$want" ]]; then
      echo "$name: the record says '$got', not '$want'" >&2
      failed=1
    fi
    echo "$fw $image ($cpu): $got; init exit $status" >> "$entropy"
    records+=("$out/$name/record.json")
  done
done
cat "$entropy"

# And the kernel erases a seed it was given.
printf 'fzkml.ktest=entropy.firmware-seed-erased\n' > "$work/entropy-cmdline.txt"
target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$kernel" \
  --file init="$init" --cmdline "$work/entropy-cmdline.txt" \
  --out "$work/entropy.img" --manifest "$out/inputs/entropy-erased-manifest.json"
name=ovmf-ktest-entropy-seed-erased
"$harness" run --name "$name" --expect pass --out "$out/$name" --rng virtio \
  --payload kernel --firmware ovmf --disk "$work/entropy.img" \
  --artifact "kernel=$kernel" --artifact "loader=$loader" || failed=1
if ! grep -q '^ktest: firmware seed given: true' "$out/$name/serial.log"; then
  echo "$name: the firmware gave no seed" >&2
  failed=1
fi
records+=("$out/$name/record.json")

step "validate records"
"$harness" validate "${records[@]}" || failed=1

step "symbolise the nested-fault backtraces (KOS-210)"
# The fault three calls deep must symbolise, against the ELF that was
# booted (the build IDs must match), to the three test functions, innermost
# first.
for fw in ovmf seabios; do
  log="$out/$fw-ktest-backtrace/serial.log"
  sym="$out/$fw-ktest-backtrace/backtrace.txt"
  if ! target/debug/fzkml-symbolize --elf "$kernel" "$log" > "$sym"; then
    echo "$fw: symbolising the backtrace failed" >&2
    failed=1
    continue
  fi
  cat "$sym"
  order="$(grep -oE 'ktest::diag_(inner|middle|outer)' "$sym" | tr '\n' ' ')"
  if [[ "$order" != "ktest::diag_inner ktest::diag_middle ktest::diag_outer " ]]; then
    echo "$fw: backtrace does not name diag_inner, diag_middle, diag_outer in order: $order" >&2
    failed=1
  fi
done

step "boot milestones on both paths (machine acceptance)"
# Each suite boot must reach every milestone in order, from the firmware's
# handoff to the test summary, carry the kernel just built (the same digest
# on the BIOS and the UEFI path), print each banner once (no reset loop) and
# report no exception, kernel error or panic. Emulator evidence only.
kernel_sha="$(sha256sum "$kernel" | cut -d' ' -f1)"
for fw in ovmf seabios; do
  if ! python3 -I tools/ci/milestones.py --firmware "$fw" --kernel-sha256 "$kernel_sha" \
      "$out/$fw-ktest-suite/serial.log"; then
    failed=1
  fi
done

step "one image, one kernel, both firmware paths (suite boots)"
# The same check os-qemu runs on the loader banners (KOS-109), on the suite
# boots: both records name one disk image, the kernel built above and one
# source revision; both loaders printed its digest; both ended through
# isa-debug-exit with the pass value 0x10, without a timeout, after at least
# one executed test and none failed. Emulator evidence only.
python3 -I tools/ci/dual_boot.py --kernel-sha256 "$kernel_sha" \
  --debug-exit 0x10 --min-tests 1 --firmware ovmf,seabios \
  "$out/ovmf-ktest-suite" "$out/seabios-ktest-suite" \
  > "$out/dual-boot.log" || failed=1
cat "$out/dual-boot.log"

step "BootInfo on both paths (KOS-110)"
# The suite's boot-info.dump test printed what each loader handed over. Every
# difference must be one ADR 0003 expects, and free memory must agree within
# the tolerance. Each map must also match, page by page, what its firmware
# reported: SeaBIOS's E820 log, and the raw UEFI map the loader prints.
# OUT_DIR/bootinfo keeps both dumps and the report. Emulator evidence only.
python3 -I tools/ci/bootinfo_diff.py --out "$out/bootinfo" \
  --bios-e820 "$out/seabios-ktest-suite/firmware.log" --uefi-raw \
  "$out/ovmf-ktest-suite/serial.log" "$out/seabios-ktest-suite/serial.log" || failed=1

step "BootInfo with 64 MiB and 5 GiB of memory (KOS-110)"
# The suite boots have 256 MiB. 64 MiB leaves the loaders little room, and
# 5 GiB puts RAM above 4 GiB, where the firmware reports a second range.
# Reports go to OUT_DIR/bootinfo-<MiB>. Emulator evidence only.
for mib in 64 5120; do
  memory_records=()
  for fw in ovmf seabios; do
    l="$loader"
    [[ "$fw" == seabios ]] && l="$stage2"
    name="$fw-bootinfo-$mib"
    "$harness" run --name "$name" --expect pass --out "$out/$name" \
      --payload kernel --firmware "$fw" --disk "$work/bootinfo.img" --memory-mib "$mib" \
      --artifact "kernel=$small_kernel" --artifact "loader=$l" || failed=1
    memory_records+=("$out/$name/record.json")
  done
  "$harness" validate "${memory_records[@]}" || failed=1
  records+=("${memory_records[@]}")
  python3 -I tools/ci/bootinfo_diff.py --out "$out/bootinfo-$mib" \
    --bios-e820 "$out/seabios-bootinfo-$mib/firmware.log" --uefi-raw \
    "$out/ovmf-bootinfo-$mib/serial.log" "$out/seabios-bootinfo-$mib/serial.log" || failed=1
done

step "measured timer rate (KOS-206)"
# The evidence for KOS-206: the rate the timer test measured on each boot
# path, and the platform the kernel found. The test itself enforces the
# tolerance; this collects the numbers in one file.
rates="$out/timer-rate.txt"
: > "$rates"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if ! grep -q '^fzkml-timer: ' "$log"; then
    echo "$fw: no fzkml-timer line in the suite log" >&2
    failed=1
    continue
  fi
  grep -E '^(acpi|apic|clock|fzkml-timer): |^ktest: (pit says|[0-9]+ reads)' "$log" | sed "s/^/$fw: /" >> "$rates"
done
cat "$rates"

step "per-thread progress (KOS-209)"
# The evidence for KOS-209: what each thread counted and how often it ran and
# was preempted, on each boot path. The tests enforce the limits.
progress="$out/sched-progress.txt"
: > "$progress"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if [[ "$(grep -c '^fzkml-sched: thread ' "$log")" != 4 ]]; then
    echo "$fw: the suite log lacks the four threads' progress" >&2
    failed=1
  fi
  grep '^fzkml-sched: ' "$log" | sed "s/^/$fw: /" >> "$progress" || true
done
cat "$progress"

step "user fault reports (KOS-303)"
# The evidence for KOS-303: the report each misbehaving user program ended
# with, on each boot path. The tests compare the words.
faults="$out/user-faults.txt"
: > "$faults"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if ! grep -q '^fzkml-user: write its own text: ' "$log"; then
    echo "$fw: the suite log lacks the user fault reports" >&2
    failed=1
  fi
  grep '^fzkml-user: ' "$log" | sed "s/^/$fw: /" >> "$faults" || true
done
cat "$faults"

step "system calls (KOS-304)"
# The evidence for KOS-304: what calls from ring 3 returned, on each boot path.
calls="$out/syscalls.txt"
: > "$calls"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if ! grep -q '^fzkml-syscall: entropy_get' "$log"; then
    echo "$fw: the suite log lacks the system call results" >&2
    failed=1
  fi
  grep '^fzkml-syscall: ' "$log" | sed "s/^/$fw: /" >> "$calls" || true
done
cat "$calls"

step "shared memory (KOS-307)"
# The evidence for KOS-307: what the writer and the reader saw, and how each
# faulted, on each boot path. The tests compare the words.
shared="$out/shared-memory.txt"
: > "$shared"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if ! grep -q '^fzkml-shm: after revocation: ' "$log"; then
    echo "$fw: the suite log lacks the shared-memory faults" >&2
    failed=1
  fi
  grep '^fzkml-shm: ' "$log" | sed "s/^/$fw: /" >> "$shared" || true
done
cat "$shared"

step "logging latency (KOS-309)"
# How long one record keeps every other thread from running, on each boot path.
# Measured on an emulated UART, which takes a byte at once; the time on a real
# wire is calculated.
latency="$out/log-latency.txt"
: > "$latency"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if ! grep -q '^fzkml-log: ' "$log"; then
    echo "$fw: the suite log lacks the logging latency" >&2
    failed=1
  fi
  grep '^fzkml-log: ' "$log" | sed "s/^/$fw: /" >> "$latency" || true
done
cat "$latency"

step "capabilities (KOS-305)"
# The evidence for KOS-305: what a process could do with the slots it holds and
# those it does not, and when a revoked one stopped working.
caps="$out/capabilities.txt"
: > "$caps"
for fw in ovmf seabios; do
  log="$out/$fw-ktest-suite/serial.log"
  if ! grep -q '^fzkml-caps: revoked in ' "$log"; then
    echo "$fw: the suite log lacks the capability results" >&2
    failed=1
  fi
  grep '^fzkml-caps: ' "$log" | sed "s/^/$fw: /" >> "$caps" || true
done
cat "$caps"

{
  echo "## os-kernel"
  echo
  echo "Host tests, Miri ($nightly) and the in-kernel suite on both boot paths. Emulator runs, not hardware results."
  echo
  echo "| Case | Expected | Outcome | Tests |"
  echo "|---|---|---|---|"
  for r in "${records[@]}"; do
    [[ -f "$r" ]] || continue
    python3 -I - "$r" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
tests = ", ".join(f"{t['name']} {t['outcome']}" for t in r["tests"])
print(f"| `{r['name']}` | {r['expected_outcome']} | {r['outcome']} | {tests} |")
PY
  done
  echo
  echo "BootInfo, UEFI against BIOS (KOS-110):"
  echo
  echo '```'
  cat "$out/bootinfo/report.txt" 2>/dev/null || echo "not compared"
  echo '```'
  echo
  echo "Measured timer rate (KOS-206):"
  echo
  echo '```'
  grep 'fzkml-timer: ' "$rates" || true
  echo '```'
} >> "$summary"

exit "$failed"
