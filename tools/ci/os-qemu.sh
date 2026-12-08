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

# name | expected outcome | harness arguments
cases=(
  "ovmf-efi-stub-pass|pass|--firmware ovmf --efi-app $efi_stub"
  "ovmf-mkimage-disk-stub-pass|pass|--firmware ovmf --disk $disk_dir/stub-disk.img"
  "seabios-boot-sector-pass|pass|--firmware seabios --disk $out/inputs/bios-pass.img"
  "seabios-boot-sector-fail|fail|--firmware seabios --disk $out/inputs/bios-fail.img"
  "seabios-boot-sector-timeout|timeout|--firmware seabios --disk $out/inputs/bios-hang.img --timeout-secs 10"
)

failed=0
records=()
for c in "${cases[@]}"; do
  IFS='|' read -r name expect args <<<"$c"
  step "run $name (expect $expect)"
  # shellcheck disable=SC2086 # args is a word list on purpose
  if ! "$harness" run --name "$name" --payload test-stub --expect "$expect" \
      --out "$out/$name" $args; then
    failed=1
  fi
  records+=("$out/$name/record.json")
done

step "validate records"
"$harness" validate "${records[@]}" || failed=1

{
  echo "## os-qemu"
  echo
  echo "Emulator runs of the harness test stubs. Not kernel results, not hardware results."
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
