#!/usr/bin/env bash
# KOS-105 acceptance: the image builder is deterministic, and the kernel
# inside the image is the kernel that was built. Run by
# .github/workflows/os-image.yml and runnable locally from the repository root.
#
#   tools/ci/os-image.sh [OUT_DIR]        (default: target/os-image)
#
# 1. Build the kernel, the UEFI loader (KOS-104), the BIOS loader's two
#    stages (KOS-106) and fzkml-mkimage.
# 2. Copy the inputs into two separate directories and build an image from
#    each, in separate processes. The two image digests and manifests must be
#    identical.
# 3. Cut the kernel's bytes out of the image at the LBA and length the
#    manifest gives, and out again at the LBA and length the boot map gives,
#    using dd. Both must hash to the standalone kernel ELF's SHA-256. The
#    initramfs is cut out and checked the same way, and the manifest's
#    SHA-256 of every input must be that input's.
# 4. Check the BIOS stages in the image: stage 1 in the MBR code area with
#    the stage-2 LBA patched in, stage 2 at that LBA.
#
# 5. Build the kernel and loaders from two checkout paths and two cargo homes;
#    the digests must be equal (KOS-113, tools/ci/repro.sh).
#
# OUT_DIR gets both manifests, the digests and a log; not the images.
set -euo pipefail

out="${1:-target/os-image}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
rm -rf "$out"
mkdir -p "$out"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

step() { printf '\n== %s\n' "$*"; }
sha() { sha256sum "$1" | awk '{print $1}'; }

step "build"
cargo build -p fzkml-mkimage --locked
cargo build -p fzkml-kernel --target x86_64-unknown-none --release --locked
cargo build -p fzkml-boot-uefi --target x86_64-unknown-uefi --release --locked
cargo build -p fzkml-boot-bios --target x86_64-unknown-none --release --locked
mkimage="$PWD/target/debug/fzkml-mkimage"
kernel=target/x86_64-unknown-none/release/fzkml-kernel
loader=target/x86_64-unknown-uefi/release/fzkml-boot-uefi.efi
stage1=target/x86_64-unknown-none/release/fzkml-bios-stage1
stage2=target/x86_64-unknown-none/release/fzkml-bios-stage2
printf 'console=ttyS0' > "$work/cmdline.txt"
# Until the initramfs format exists (KOS-308) any bytes do; two sectors and
# a bit, so that a wrong length or a missed last sector changes the hash.
python3 -I -c 'import sys; sys.stdout.buffer.write(bytes(i * 7 % 251 for i in range(1100)))' > "$work/initrd.img"

for side in a b; do
  step "image $side"
  mkdir -p "$work/$side"
  cp "$kernel" "$work/$side/kernel.elf"
  cp "$loader" "$work/$side/loader.efi"
  cp "$work/cmdline.txt" "$work/$side/cmdline.txt"
  cp "$work/initrd.img" "$work/$side/initrd.img"
  cp "$stage1" "$work/$side/stage1.bin"
  cp "$stage2" "$work/$side/stage2.bin"
  (cd "$work/$side" && "$mkimage" --loader-efi loader.efi --kernel kernel.elf \
      --initrd initrd.img --cmdline cmdline.txt --bios-stage1 stage1.bin --bios-stage2 stage2.bin \
      --out disk.img --manifest manifest.json)
  cp "$work/$side/manifest.json" "$out/manifest-$side.json"
done

failed=0
check() { # check DESCRIPTION LEFT RIGHT
  if [[ "$2" == "$3" ]]; then
    echo "ok: $1 ($2)"
  else
    echo "FAILED: $1: $2 != $3"
    failed=1
  fi
}

step "compare"
img_a="$(sha "$work/a/disk.img")"
img_b="$(sha "$work/b/disk.img")"
kernel_sha="$(sha "$kernel")"
{
  check "image digests equal" "$img_a" "$img_b"
  check "manifests equal" "$(sha "$out/manifest-a.json")" "$(sha "$out/manifest-b.json")"
  check "manifest image digest" "$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["image"]["sha256"])' "$out/manifest-a.json")" "$img_a"

  read -r lba bytes < <(python3 -I - "$out/manifest-a.json" <<'PY'
import json, sys
m = json.load(open(sys.argv[1]))
f = next(f for f in m["files"] if f["path"] == "\\FZKML\\KERNEL.ELF")
print(f["first_lba"], f["bytes"])
PY
)
  dd if="$work/a/disk.img" of="$work/kernel-from-manifest" bs=512 skip="$lba" count=$(((bytes + 511) / 512)) status=none
  truncate -s "$bytes" "$work/kernel-from-manifest"
  check "kernel at manifest LBA $lba hashes to the standalone ELF" "$(sha "$work/kernel-from-manifest")" "$kernel_sha"

  # Boot map: first sector of the BIOS boot partition (LBA 2048), record 0.
  read -r map_lba map_bytes map_sha < <(python3 -I - "$work/a/disk.img" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as f:
    f.seek(2048 * 512)
    m = f.read(512)
assert m[:8] == b"FZKBMAP1", m[:8]
lba, n = struct.unpack_from("<QQ", m, 16)
print(lba, n, m[32:64].hex())
PY
)
  dd if="$work/a/disk.img" of="$work/kernel-from-map" bs=512 skip="$map_lba" count=$(((map_bytes + 511) / 512)) status=none
  truncate -s "$map_bytes" "$work/kernel-from-map"
  check "kernel at boot-map LBA $map_lba hashes to the standalone ELF" "$(sha "$work/kernel-from-map")" "$kernel_sha"
  check "boot-map kernel SHA-256" "$map_sha" "$kernel_sha"

  # The initramfs, from the manifest's file entry and boot-map record 1.
  initrd_sha="$(sha "$work/initrd.img")"
  while read -r from lba bytes recorded; do
    dd if="$work/a/disk.img" of="$work/initrd-from-image" bs=512 skip="$lba" count=$(((bytes + 511) / 512)) status=none
    truncate -s "$bytes" "$work/initrd-from-image"
    check "initramfs at $from LBA $lba hashes to the input" "$(sha "$work/initrd-from-image")" "$initrd_sha"
    check "$from initramfs SHA-256" "$recorded" "$initrd_sha"
  done < <(python3 -I - "$out/manifest-a.json" "$work/a/disk.img" <<'PY'
import json, struct, sys
f = next(f for f in json.load(open(sys.argv[1]))["files"] if f["path"] == "\\FZKML\\INITRD.IMG")
print("manifest", f["first_lba"], f["bytes"], f["sha256"])
with open(sys.argv[2], "rb") as d:
    d.seek(2048 * 512)
    m = d.read(512)
lba, n = struct.unpack_from("<QQ", m, 64)
print("boot-map", lba, n, m[80:112].hex())
PY
)

  # The manifest's digest of each input.
  for i in "kernel $kernel" "loader_efi $loader" "bios_stage1 $stage1" "bios_stage2 $stage2" \
      "initrd $work/initrd.img" "cmdline $work/cmdline.txt"; do
    read -r key path <<<"$i"
    check "manifest $key SHA-256" "$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["inputs"][sys.argv[2]]["sha256"])' "$out/manifest-a.json" "$key")" "$(sha "$path")"
  done

  # BIOS stages: stage 1 with bytes 8..16 (the stage-2 LBA) masked, and
  # stage 2 at that LBA for the boot map's sector count.
  read -r s1_ok s2_lba s2_sectors < <(python3 -I - "$work/a/disk.img" "$stage1" <<'PY'
import struct, sys
img = open(sys.argv[1], "rb")
s1 = open(sys.argv[2], "rb").read()
mbr = img.read(512)
img.seek(2048 * 512)
m = img.read(512)
lba = struct.unpack_from("<Q", mbr, 8)[0]
same = mbr[:8] == s1[:8] and mbr[16:len(s1)] == s1[16:]
print("yes" if same else "no", lba, struct.unpack_from("<I", m, 12)[0])
PY
)
  check "stage 1 in the MBR" "$s1_ok" "yes"
  dd if="$work/a/disk.img" of="$work/stage2-from-image" bs=512 skip="$s2_lba" count="$s2_sectors" status=none
  truncate -s "$(stat -c %s "$stage2")" "$work/stage2-from-image"
  check "stage 2 at LBA $s2_lba hashes to the built stage 2" "$(sha "$work/stage2-from-image")" "$(sha "$stage2")"
} | tee "$out/compare.log"
grep -q '^FAILED' "$out/compare.log" && failed=1

step "same digests from another path"
tools/ci/repro.sh "$out/repro.txt" || failed=1

{
  echo "## os-image"
  echo
  echo "| Check | Value |"
  echo "|---|---|"
  echo "| Image A SHA-256 | \`$img_a\` |"
  echo "| Image B SHA-256 | \`$img_b\` |"
  echo "| Kernel ELF SHA-256 | \`$kernel_sha\` |"
  echo
  echo '```'
  cat "$out/compare.log"
  echo '```'
  echo
  echo "Reproducible build (kernel and loaders, \`qemu-test\`), from two paths:"
  echo
  echo '```'
  cat "$out/repro.txt" 2>/dev/null || echo "FAILED: digests differ"
  echo '```'
} >> "$summary"

exit "$failed"
