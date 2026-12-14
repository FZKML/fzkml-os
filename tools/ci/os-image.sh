#!/usr/bin/env bash
# KOS-105 acceptance: the image builder is deterministic, and the kernel
# inside the image is the kernel that was built. Run by
# .github/workflows/os-image.yml and runnable locally from the repository root.
#
#   tools/ci/os-image.sh [OUT_DIR]        (default: target/os-image)
#
# 1. Build the kernel, the EFI test stub (standing in for the UEFI loader
#    until KOS-104) and fzkml-mkimage.
# 2. Copy the inputs into two separate directories and build an image from
#    each, in separate processes. The two image digests and manifests must be
#    identical.
# 3. Cut the kernel's bytes out of the image at the LBA and length the
#    manifest gives, and out again at the LBA and length the boot map gives,
#    using dd. Both must hash to the standalone kernel ELF's SHA-256.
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
cargo build -p fzkml-test-stub-efi --target x86_64-unknown-uefi --locked
mkimage="$PWD/target/debug/fzkml-mkimage"
kernel=target/x86_64-unknown-none/release/fzkml-kernel
loader=target/x86_64-unknown-uefi/debug/fzkml-test-stub-efi.efi
printf 'console=ttyS0' > "$work/cmdline.txt"

for side in a b; do
  step "image $side"
  mkdir -p "$work/$side"
  cp "$kernel" "$work/$side/kernel.elf"
  cp "$loader" "$work/$side/loader.efi"
  cp "$work/cmdline.txt" "$work/$side/cmdline.txt"
  (cd "$work/$side" && "$mkimage" --loader-efi loader.efi --kernel kernel.elf \
      --cmdline cmdline.txt --out disk.img --manifest manifest.json)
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
} | tee "$out/compare.log"
grep -q '^FAILED' "$out/compare.log" && failed=1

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
} >> "$summary"

exit "$failed"
