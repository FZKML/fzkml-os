#!/usr/bin/env bash
# KOS-011: boot the harness test stubs under QEMU and validate every evidence
# record. Run by .github/workflows/os-qemu.yml and runnable locally from the
# repository root once the packages named by
# `cargo run -p fzkml-qemu -- apt-packages` are installed.
#
#   tools/ci/os-qemu.sh [OUT_DIR]        (default: target/os-qemu)
#
# Each case runs with an expected outcome; the script fails if any case
# differs from its expectation or any record fails schema validation.
set -euo pipefail

out="${1:-target/os-qemu}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
rm -rf "$out"
mkdir -p "$out/inputs"

step() { printf '\n== %s\n' "$*"; }

step "build harness and EFI stub"
cargo build -p fzkml-qemu --locked
cargo build -p fzkml-test-stub-efi --target x86_64-unknown-uefi --locked
harness=target/debug/fzkml-qemu
efi_stub=target/x86_64-unknown-uefi/debug/fzkml-test-stub-efi.efi

step "build BIOS boot-sector stubs"
"$harness" stub-bios --out "$out/inputs/bios-pass.img"
"$harness" stub-bios --out "$out/inputs/bios-fail.img" --exit-value 0x11
"$harness" stub-bios --out "$out/inputs/bios-hang.img" --hang

step "build a disk image with mkimage (KOS-105)"
# The EFI stub stands in for the UEFI loader (KOS-104) at
# \EFI\BOOT\BOOTX64.EFI: OVMF must find and run it from the GPT/FAT32 image.
# The image (about 133 MiB) stays out of OUT_DIR, which is uploaded; its
# SHA-256 is in the record and the manifest is kept.
cargo build -p fzkml-mkimage --locked
cargo build -p fzkml-kernel --target x86_64-unknown-none --locked
disk_dir="$(mktemp -d)"
trap 'rm -rf "$disk_dir"' EXIT
target/debug/fzkml-mkimage --loader-efi "$efi_stub" \
  --kernel target/x86_64-unknown-none/debug/fzkml-kernel \
  --out "$disk_dir/stub-disk.img" --manifest "$out/inputs/stub-disk-manifest.json"

step "build the kernel and the kernel-boot stubs (KOS-103, KOS-107)"
# The kernel-boot stub embeds the kernel, command line, initramfs and an
# optional BootInfo fault at build time, so it is built once per variant.
# The kernel is built with `qemu-test`, which lets `fzkml.test=` and every
# controlled failure end the run through isa-debug-exit. The stubs stay out
# of OUT_DIR with the disk image.
FZKML_SOURCE_REV="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
export FZKML_SOURCE_REV
cargo build -p fzkml-kernel --target x86_64-unknown-none --features qemu-test --locked
cp target/x86_64-unknown-none/debug/fzkml-kernel "$disk_dir/kernel-qemu-test.elf"
# Until the initramfs format exists (KOS-3xx), the kernel only checks that
# one was handed over.
printf 'fzkml test initramfs\n' > "$disk_dir/initrd.img"
# variant | command line | initramfs | BootInfo fault
variants=(
  "banner|fzkml.test=banner|$disk_dir/initrd.img|"
  "panic|fzkml.test=panic|$disk_dir/initrd.img|"
  "framebuffer|fzkml.test=framebuffer|$disk_dir/initrd.img|"
  "reject-magic|fzkml.test=banner|$disk_dir/initrd.img|magic"
  "reject-version|fzkml.test=banner|$disk_dir/initrd.img|version"
  "reject-overlap|fzkml.test=banner|$disk_dir/initrd.img|overlap"
  "no-initramfs|fzkml.test=banner||"
)
for v in "${variants[@]}"; do
  IFS='|' read -r variant cmdline initrd fault <<<"$v"
  FZKML_STUB_KERNEL="$disk_dir/kernel-qemu-test.elf" FZKML_STUB_CMDLINE="$cmdline" \
    FZKML_STUB_INITRD="$initrd" FZKML_STUB_CORRUPT="$fault" \
    cargo build -p fzkml-test-stub-boot --target x86_64-unknown-uefi --locked
  cp target/x86_64-unknown-uefi/debug/fzkml-test-stub-boot.efi "$disk_dir/kernel-boot-$variant.efi"
done
kb() { echo "--payload kernel --firmware ovmf --efi-app $disk_dir/kernel-boot-$1.efi"; }

step "build the UEFI and BIOS loaders and their disk images (KOS-104, KOS-106)"
# The loaders are built with `qemu-test`, so a loader failure ends the run
# with the failure code instead of halting until the timeout.
cargo build -p fzkml-boot-uefi --target x86_64-unknown-uefi --features qemu-test --locked
cargo build -p fzkml-boot-bios --target x86_64-unknown-none --features qemu-test --locked
loader="$disk_dir/fzkml-boot-uefi.efi"
cp target/x86_64-unknown-uefi/debug/fzkml-boot-uefi.efi "$loader"
stage1=target/x86_64-unknown-none/debug/fzkml-bios-stage1
stage2=target/x86_64-unknown-none/debug/fzkml-bios-stage2
kernel_sha256="$(sha256sum "$disk_dir/kernel-qemu-test.elf" | cut -d' ' -f1)"
# An ELF that fzkml-elf rejects (code 18, W^X); mkimage only checks the magic.
bad_elf=crates/fzkml-elf/tests/corpus/bad-18-rwx.elf
# image name | kernel | command line | initramfs (or empty)
images=(
  "loader-banner|$disk_dir/kernel-qemu-test.elf|fzkml.test=banner|$disk_dir/initrd.img"
  "loader-framebuffer|$disk_dir/kernel-qemu-test.elf|fzkml.test=framebuffer|$disk_dir/initrd.img"
  "loader-invalid-elf|$bad_elf||$disk_dir/initrd.img"
  "loader-no-initramfs|$disk_dir/kernel-qemu-test.elf|fzkml.test=banner|"
  "loader-bootinfo|$disk_dir/kernel-qemu-test.elf|fzkml.ktest=boot-info.dump|$disk_dir/initrd.img"
  "loader-big-initramfs|$disk_dir/kernel-qemu-test.elf|fzkml.test=banner|$disk_dir/big-initrd.img"
)
# With 64 MiB of memory, neither loader has room for this much.
truncate -s 48M "$disk_dir/big-initrd.img"
for i in "${images[@]}"; do
  IFS='|' read -r image kernel cmdline initrd <<<"$i"
  printf '%s\n' "$cmdline" > "$disk_dir/$image-cmdline.txt"
  target/debug/fzkml-mkimage --loader-efi "$loader" --kernel "$kernel" \
    ${initrd:+--initrd "$initrd"} --cmdline "$disk_dir/$image-cmdline.txt" \
    --bios-stage1 "$stage1" --bios-stage2 "$stage2" \
    --out "$disk_dir/$image.img" --manifest "$out/inputs/$image-manifest.json"
done
# Damaged copies of the banner image, for the loaders' checks: mkimage does
# not build images like these. Each is $disk_dir/damaged/<name>.img.
mkdir "$disk_dir/damaged"
python3 -I tools/ci/damage_image.py "$disk_dir/loader-banner.img" \
  "$out/inputs/loader-banner-manifest.json" "$disk_dir/damaged"
# The same image behind a boot sector that gives the BIOS loader firmware
# answers SeaBIOS never gives. Each is $disk_dir/hooked/<name>.img.
mkdir "$disk_dir/hooked"
python3 -I tools/ci/bios_hook.py write "$disk_dir/loader-bootinfo.img" \
  "$out/inputs/loader-bootinfo-manifest.json" "$disk_dir/hooked"
# Memory for the BIOS loader's files, which start at 16 MiB, and 1 to 2 MiB
# more: too little for the kernel's memory and the page tables. A fixed size
# would stop holding the files once the kernel outgrows it.
kernel_bytes="$(stat -c %s "$disk_dir/kernel-qemu-test.elf")"
files_only_mib=$((16 + (kernel_bytes + 1048575) / 1048576 + 1))
# The records name the kernel ELF and the loader the image was built from,
# so the dual-boot check below can compare them.
kernel_elf="$disk_dir/kernel-qemu-test.elf"
# ld/bd IMAGE [KERNEL]: KERNEL is the ELF the image holds, when not that one.
ld() { echo "--payload kernel --firmware ovmf --disk $disk_dir/$1.img --artifact kernel=${2:-$kernel_elf} --artifact loader=$loader"; }
bd() { echo "--payload kernel --firmware seabios --disk $disk_dir/$1.img --artifact kernel=${2:-$kernel_elf} --artifact loader=$stage2"; }

# name | expected outcome | line the serial log must contain (or empty; with
# `=`, all the log may contain) | harness arguments
cases=(
  "ovmf-efi-stub-pass|pass|fzkml-test: efi-app-serial pass|--payload test-stub --firmware ovmf --efi-app $efi_stub"
  "ovmf-mkimage-disk-stub-pass|pass|fzkml-test: efi-app-serial pass|--payload test-stub --firmware ovmf --disk $disk_dir/stub-disk.img"
  "ovmf-kernel-banner|pass|framebuffer: none; serial only|$(kb banner)"
  "ovmf-kernel-framebuffer|pass|fzkml-test: kernel-framebuffer pass|$(kb framebuffer) --display std-vga --screenshot-on fzkml-fb:"
  "ovmf-kernel-panic|fail|fzkml-panic: forced by fzkml.test=panic|$(kb panic)"
  "ovmf-kernel-reject-magic|fail|BOOTINFO-REJECT 2 BadMagic|$(kb reject-magic)"
  "ovmf-kernel-reject-version|fail|BOOTINFO-REJECT 3 UnsupportedVersion|$(kb reject-version)"
  "ovmf-kernel-reject-overlap|fail|BOOTINFO-REJECT 13 MemoryMapOverlap|$(kb reject-overlap)"
  "ovmf-kernel-no-initramfs|fail|FZKML-KERNEL-ERROR no-initramfs|$(kb no-initramfs)"
  "ovmf-uefi-loader-banner|pass|kernel-sha256 $kernel_sha256|$(ld loader-banner)"
  "ovmf-uefi-loader-framebuffer|pass|fzkml-test: kernel-framebuffer pass|$(ld loader-framebuffer) --display std-vga --screenshot-on fzkml-fb:"
  "ovmf-uefi-loader-invalid-elf|fail|FZKML-LOADER-ERROR invalid-elf|$(ld loader-invalid-elf "$bad_elf")"
  # The firmware's own ESP holds only the loader: no \FZKML\KERNEL.ELF.
  "ovmf-uefi-loader-missing-kernel|fail|FZKML-LOADER-ERROR missing-kernel|--payload kernel --firmware ovmf --efi-app $loader"
  "ovmf-uefi-loader-cmdline-not-utf8|fail|FZKML-LOADER-ERROR read-error: CMDLINE.TXT is not UTF-8|$(ld damaged/cmdline-not-utf8)"
  "ovmf-uefi-loader-cmdline-too-long|fail|FZKML-LOADER-ERROR read-error: file larger than the loader accepts|$(ld damaged/cmdline-too-long)"
  "ovmf-uefi-loader-out-of-memory|fail|FZKML-LOADER-ERROR out-of-memory: AllocatePages|$(ld loader-big-initramfs) --memory-mib 64"
  "ovmf-uefi-loader-unsupported-cpu|fail|FZKML-LOADER-ERROR unsupported-cpu|$(ld loader-banner) --cpu qemu64,-nx"
  "ovmf-uefi-loader-no-acpi|fail|FZKML-LOADER-ERROR bootinfo: no ACPI RSDP|$(ld loader-banner) --no-acpi"
  # No INITRD.IMG is not a loader error (KOS-104): the loader must enter the
  # kernel with FLAG_INITRAMFS clear, and the kernel reports it.
  "ovmf-uefi-loader-no-initramfs|fail|FZKML-KERNEL-ERROR no-initramfs|$(ld loader-no-initramfs)"
  "seabios-bios-loader-banner|pass|kernel-sha256 $kernel_sha256|$(bd loader-banner)"
  "seabios-bios-loader-invalid-elf|fail|FZKML-LOADER-ERROR invalid-elf|$(bd loader-invalid-elf "$bad_elf")"
  "seabios-bios-loader-stale-boot-map|fail|FZKML-LOADER-ERROR stale-boot-map: KERNEL.ELF|$(bd damaged/stale-kernel)"
  "seabios-bios-loader-stale-initramfs|fail|FZKML-LOADER-ERROR stale-boot-map: INITRD.IMG|$(bd damaged/stale-initrd)"
  "seabios-bios-loader-missing-kernel|fail|FZKML-LOADER-ERROR missing-kernel|$(bd damaged/no-kernel)"
  "seabios-bios-loader-unreadable-kernel|fail|FZKML-LOADER-ERROR read-error: INT 13h read failed|$(bd damaged/kernel-past-end)"
  "seabios-bios-loader-kernel-too-large|fail|FZKML-LOADER-ERROR read-error: file larger than 512 MiB|$(bd damaged/kernel-too-large)"
  # The limit is 512 MiB: at it, only memory is missing. The high half of
  # the length counts, and an LBA that overflows is a read error.
  "seabios-bios-loader-kernel-at-limit|fail|out-of-memory: the files do not fit in usable memory|$(bd damaged/kernel-at-limit)"
  "seabios-bios-loader-kernel-over-4gib|fail|FZKML-LOADER-ERROR read-error: file larger than 512 MiB|$(bd damaged/kernel-over-4gib)"
  "seabios-bios-loader-kernel-last-lba|fail|FZKML-LOADER-ERROR read-error: INT 13h read failed|$(bd damaged/kernel-last-lba)"
  "seabios-bios-loader-cmdline-not-utf8|fail|FZKML-LOADER-ERROR read-error: CMDLINE.TXT is not UTF-8|$(bd damaged/cmdline-not-utf8)"
  "seabios-bios-loader-cmdline-too-long|fail|FZKML-LOADER-ERROR read-error: CMDLINE.TXT is too long|$(bd damaged/cmdline-too-long)"
  "seabios-bios-loader-out-of-memory|fail|out-of-memory: the usable range at 16 MiB is too small|$(bd loader-banner) --memory-mib $files_only_mib"
  # Stage 2 must refuse these before it copies: the kernel ends past 17 MiB,
  # the initramfs past 64 MiB.
  "seabios-bios-loader-kernel-past-ram|fail|out-of-memory: the files do not fit in usable memory|$(bd loader-banner) --memory-mib 17"
  "seabios-bios-loader-initramfs-past-ram|fail|out-of-memory: the files do not fit in usable memory|$(bd loader-big-initramfs) --memory-mib 64"
  # No NX, then no long mode either: both stop in stage 2's real-mode code.
  "seabios-bios-loader-unsupported-cpu-no-nx|fail|FZKML-LOADER-ERROR unsupported-cpu|$(bd loader-banner) --cpu qemu64,-nx"
  "seabios-bios-loader-unsupported-cpu-32-bit|fail|FZKML-LOADER-ERROR unsupported-cpu|$(bd loader-banner) --cpu qemu32"
  # Stage 1 has room only for one letter, and halts: M for a bad boot map, R
  # for a failed read, L for no INT 13h extensions (answered by the hook).
  "seabios-bios-loader-bad-boot-map|timeout|=M|$(bd damaged/bad-map) --timeout-secs 10"
  "seabios-bios-loader-stage2-empty|timeout|=M|$(bd damaged/stage2-empty) --timeout-secs 10"
  "seabios-bios-loader-stage2-too-large|timeout|=M|$(bd damaged/stage2-too-large) --timeout-secs 10"
  "seabios-bios-loader-stage2-past-end|timeout|=R|$(bd damaged/stage2-past-end) --timeout-secs 10"
  "seabios-bios-hook-no-lba|timeout|=L|$(bd hooked/no-lba) --timeout-secs 10"
  # Firmware answers from the hook (tools/ci/bios_hook.py). Those that boot
  # are compared with the hook's map below.
  "seabios-bios-hook-a20-off|pass|bootinfo-dump: end|$(bd hooked/a20-off)"
  "seabios-bios-hook-e820-kinds|pass|bootinfo-dump: end|$(bd hooked/e820-kinds)"
  "seabios-bios-hook-e820-ram-is-entry-128|pass|bootinfo-dump: end|$(bd hooked/e820-ram-is-entry-128)"
  "seabios-bios-hook-e820-ram-is-entry-129|fail|out-of-memory: more than 128 E820 entries|$(bd hooked/e820-ram-is-entry-129)"
  "seabios-bios-hook-e820-reserved-is-entry-129|fail|out-of-memory: more than 128 E820 entries|$(bd hooked/e820-reserved-is-entry-129)"
  "seabios-bios-hook-e820-empty|fail|out-of-memory: no E820 memory map|$(bd hooked/e820-empty)"
  "seabios-bios-hook-e820-endless|fail|out-of-memory: the E820 memory map has no end|$(bd hooked/e820-endless)"
  "seabios-bios-hook-e820-endless-empty|fail|out-of-memory: the E820 memory map has no end|$(bd hooked/e820-endless-empty)"
  "seabios-bios-hook-e820-hole-in-files|fail|out-of-memory: the files do not fit in usable memory|$(bd hooked/e820-hole-in-files)"
  "seabios-bios-hook-e820-hole-after-files|fail|out-of-memory: the usable range at 16 MiB is too small|$(bd hooked/e820-hole-after-files)"
  "seabios-bios-hook-e820-ram-above-files|fail|out-of-memory: the files do not fit in usable memory|$(bd hooked/e820-ram-above-files)"
  "seabios-bios-hook-e820-ram-split|fail|out-of-memory: the files do not fit in usable memory|$(bd hooked/e820-ram-split)"
  "seabios-bios-hook-e820-ram-to-the-end|fail|out-of-memory: page-table pool exhausted|$(bd hooked/e820-ram-to-the-end)"
  "seabios-bios-hook-e820-low-memory-ends-early|fail|out-of-memory: 0x70000-0x86fff is not usable memory|$(bd hooked/e820-low-memory-ends-early)"
  "seabios-bios-loader-no-initramfs|fail|FZKML-KERNEL-ERROR no-initramfs|$(bd loader-no-initramfs)"
  "seabios-boot-sector-pass|pass|fzkml-test: boot-sector-serial pass|--payload test-stub --firmware seabios --disk $out/inputs/bios-pass.img"
  "seabios-boot-sector-fail|fail||--payload test-stub --firmware seabios --disk $out/inputs/bios-fail.img"
  "seabios-boot-sector-timeout|timeout||--payload test-stub --firmware seabios --disk $out/inputs/bios-hang.img --timeout-secs 10"
)

failed=0
records=()
for c in "${cases[@]}"; do
  IFS='|' read -r name expect diagnostic args <<<"$c"
  step "run $name (expect $expect)"
  # shellcheck disable=SC2086 # args is a word list on purpose
  if ! "$harness" run --name "$name" --expect "$expect" \
      --out "$out/$name" $args; then
    failed=1
  fi
  # A panic in a positive case fails it, whatever the exit code says.
  if [[ "$expect" == pass ]] && grep -qF -- "fzkml-panic:" "$out/$name/serial.log"; then
    echo "$name: panic marker in a positive case" >&2
    failed=1
  fi
  # The outcome alone does not say why a run failed: check the diagnostic.
  if [[ "$diagnostic" == =* ]]; then
    if [[ "$(tr -d '\r\n' < "$out/$name/serial.log")" != "${diagnostic#=}" ]]; then
      echo "$name: serial log is not exactly: ${diagnostic#=}" >&2
      failed=1
    fi
  elif [[ -n "$diagnostic" ]] && ! grep -qF -- "$diagnostic" "$out/$name/serial.log"; then
    echo "$name: serial log lacks: $diagnostic" >&2
    failed=1
  fi
  # A screenshot must show text, not a blank screen; keep a PNG copy.
  if [[ -f "$out/$name/screenshot.ppm" ]]; then
    python3 -I tools/ci/screenshot.py "$out/$name/screenshot.ppm" "$out/$name/screenshot.png" || failed=1
  fi
  records+=("$out/$name/record.json")
done

step "BIOS memory map against the hook's E820 maps (KOS-106, KOS-110)"
# Every range the kernel was given must have the kind ADR 0003 gives the
# entry the hook answered with. SeaBIOS itself only reports types 1 and 2.
for name in a20-off e820-kinds e820-ram-is-entry-128; do
  python3 -I tools/ci/bios_hook.py check "$name" \
    "$out/seabios-bios-hook-$name/serial.log" || failed=1
done

step "driver libraries against QEMU's devices, without a guest (KOS-403, KOS-404, KOS-410, KOS-502)"
# The machine's CPU only halts; no kernel runs. The host tests reach the device
# models through QEMU's qtest socket (tools/qtest). A test that did not run
# is a failure, so the count is checked too.
qtest_expected=28
if cargo test -p fzkml-qtest --locked -- --ignored --nocapture > "$out/qtest.log" 2>&1 &&
  [[ "$(sed -n 's/^test result: ok\. \([0-9]*\) passed.*/\1/p' "$out/qtest.log" | awk '{ n += $1 } END { print n }')" == "$qtest_expected" ]]; then
  grep -E '^\.*[0-9a-f]{2}:|^test result: ok\. [1-9]' "$out/qtest.log"
else
  cat "$out/qtest.log" >&2
  echo "qtest: expected $qtest_expected passed tests" >&2
  failed=1
fi

step "kernel diagnostics (KOS-103)"
# The outcomes alone do not show why a kernel run ended: the banner run
# must have printed the kernel banner and no panic, and the forced-panic run
# must have panicked with its message, not stopped for another reason.
python3 -I - "$out/ovmf-kernel-banner/record.json" "$out/ovmf-kernel-panic/record.json" <<'PY' || failed=1
import json, sys
banner, panic = (json.load(open(p)) for p in sys.argv[1:])
problems = []
if banner["panic"]["detected"] or [t["name"] for t in banner["tests"]] != ["kernel-banner"]:
    problems.append("ovmf-kernel-banner: expected one kernel-banner test and no panic")
msg = panic["panic"]["message"] or ""
if not panic["panic"]["detected"] or not msg.startswith("forced by fzkml.test=panic at kernel/src/"):
    problems.append(f"ovmf-kernel-panic: no forced-panic diagnostic (got {msg!r})")
if panic["exit"]["debug_exit_value"] != 0x11:
    problems.append("ovmf-kernel-panic: did not exit with the failure code 0x11")
for p in problems:
    print(p, file=sys.stderr)
if not problems:
    print("kernel diagnostics: banner run clean; panic run panicked with its message and exit 0x11")
sys.exit(1 if problems else 0)
PY

step "validate records"
"$harness" validate "${records[@]}" || failed=1

step "dual boot: one image, one kernel, both loaders (KOS-109)"
# The OVMF and SeaBIOS banner runs booted the same image. Both records must
# name that image and the one kernel ELF built above, both must have
# passed, and both loaders must have printed that ELF's SHA-256.
python3 -I tools/ci/dual_boot.py --kernel-sha256 "$kernel_sha256" \
  "$out/ovmf-uefi-loader-banner" "$out/seabios-bios-loader-banner" \
  > "$out/dual-boot.log" || failed=1
cat "$out/dual-boot.log"

{
  echo "## os-qemu"
  echo
  echo "Emulator runs of the harness test stubs and the kernel skeleton. Not hardware results."
  echo
  echo "Dual boot (one image, one kernel, OVMF and SeaBIOS):"
  echo
  echo '```'
  cat "$out/dual-boot.log" 2>/dev/null || echo "not run"
  echo '```'
  echo
  echo "| Case | Firmware | Expected | Outcome | Debug exit | ms |"
  echo "|---|---|---|---|---|---|"
  for r in "${records[@]}"; do
    [[ -f "$r" ]] || continue
    python3 -I - "$r" <<'EOF'
import json, sys
r = json.load(open(sys.argv[1]))
e = r["exit"]
v = "—" if e["debug_exit_value"] is None else hex(e["debug_exit_value"])
print(f"| `{r['name']}` | {r['firmware']['name']} {r['firmware']['version']} | {r['expected_outcome']} | {r['outcome']} | {v} | {e['duration_ms']} |")
EOF
  done
} >> "$summary"

exit "$failed"
