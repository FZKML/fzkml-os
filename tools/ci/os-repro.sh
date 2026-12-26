#!/usr/bin/env bash
# KOS-704: reproducible builds. Run by .github/workflows/os-repro.yml and
# runnable locally from the repository root.
#
#   tools/ci/os-repro.sh build [OUT_DIR]     (default: target/os-repro)
#   tools/ci/os-repro.sh compare DIGESTS_A DIGESTS_B
#   tools/ci/os-repro.sh self-test
#
# build: builds the release kernel, both loaders and one disk image with
#   every host path mapped to a fixed name, and writes OUT_DIR/digests.txt
#   (SHA-256 and name) and OUT_DIR/inputs.txt (what the bytes depend on).
#   REPRO_KEEP_IMAGE=1 also keeps OUT_DIR/disk.img, for the hardware lab
#   (docs/hardware/lab-checklist.md).
# compare: fails unless both files list exactly the expected artifacts and
#   every digest matches.
# self-test: compare must reject a changed, missing, extra or malformed line.
#
# docs/REPRODUCIBLE-BUILDS.md lists the inputs. Nothing built here is a
# release: the image is experimental and unsigned.
set -euo pipefail

# Every unsigned payload, in the order digests.txt lists it.
artifacts=(
  fzkml-kernel
  fzkml-boot-uefi.efi
  fzkml-bios-stage1
  fzkml-bios-stage2
  initrd.img
  disk.img
)

die() { echo "os-repro: $*" >&2; exit 2; }

build() {
  local out="${1:-target/os-repro}" root sysroot cargo_home flags none uefi
  root="$(pwd -P)"
  # Flags from the environment would replace the ones below.
  unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS
  sysroot="$(rustc --print sysroot)"
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  export CARGO_INCREMENTAL=0
  # Inside the checkout, so that the checkout's mapping covers it too.
  export CARGO_TARGET_DIR="$root/target/repro"
  FZKML_SOURCE_REV="$(git rev-parse --short=12 HEAD)"
  export FZKML_SOURCE_REV
  rm -rf "$out" "$CARGO_TARGET_DIR"
  mkdir -p "$out"

  # cargo appends these to the flags .cargo/config.toml sets for a target.
  local p
  for p in "$root" "$cargo_home" "$sysroot"; do
    [[ "$p" != *[\"\\=]* ]] || die "path not supported: $p"
  done
  flags="\"--remap-path-prefix=$root=/fzkml-os\", \"--remap-path-prefix=$cargo_home=/cargo\", \"--remap-path-prefix=$sysroot=/rust\""
  none="target.x86_64-unknown-none.rustflags=[$flags]"
  # /Brepro: a hash of the contents, not the time, in the PE header.
  # /DEBUG:NONE: no PDB. Its ID in the PE file is a hash over host paths
  # that no flag maps.
  uefi="target.x86_64-unknown-uefi.rustflags=[$flags, \"-Clink-arg=/Brepro\", \"-Clink-arg=/DEBUG:NONE\"]"

  cargo build -p fzkml-mkimage --locked
  cargo build -p fzkml-kernel -p fzkml-boot-bios --target x86_64-unknown-none --release --locked --config "$none"
  cargo build -p fzkml-boot-uefi --target x86_64-unknown-uefi --release --locked --config "$uefi"

  local rel="$CARGO_TARGET_DIR/x86_64-unknown-none/release"
  cp "$rel/fzkml-kernel" "$rel/fzkml-bios-stage1" "$rel/fzkml-bios-stage2" \
    "$CARGO_TARGET_DIR/x86_64-unknown-uefi/release/fzkml-boot-uefi.efi" "$out/"
  printf 'console=ttyS0' > "$out/cmdline.txt"
  # The kernel stops without an initramfs. Until the format exists (KOS-308)
  # it only checks that there is one, so a fixed line stands in.
  printf 'fzkml placeholder initramfs\n' > "$out/initrd.img"
  (cd "$out" && "$CARGO_TARGET_DIR/debug/fzkml-mkimage" \
    --loader-efi fzkml-boot-uefi.efi --kernel fzkml-kernel --cmdline cmdline.txt --initrd initrd.img \
    --bios-stage1 fzkml-bios-stage1 --bios-stage2 fzkml-bios-stage2 \
    --out disk.img --manifest manifest.json)

  # No artifact may name a directory of this machine.
  local a leaked=0
  for a in "${artifacts[@]}"; do
    for p in "$root" "$cargo_home" "$sysroot"; do
      if grep -qaF -- "$p" "$out/$a"; then
        echo "os-repro: $a holds the host path $p" >&2
        leaked=1
      fi
    done
  done
  [[ "$leaked" -eq 0 ]] || return 1

  (cd "$out" && sha256sum -- "${artifacts[@]}") > "$out/digests.txt"
  {
    echo "source: $(git rev-parse HEAD)$(git diff --quiet HEAD -- || echo ' (modified)')"
    echo "rustc: $(rustc -V)"
    echo "cargo: $(cargo -V)"
    echo "Cargo.lock: $(sha256sum Cargo.lock | cut -d' ' -f1)"
    echo "flags (none): .cargo/config.toml and path remapping"
    echo "flags (uefi): path remapping, /Brepro, /DEBUG:NONE"
    echo "host: ${ImageOS:-local} ${ImageVersion:-}, $(uname -sm)"
    echo "checkout: $root"
    echo "cargo home: $cargo_home"
  } > "$out/inputs.txt"
  [[ "${REPRO_KEEP_IMAGE:-0}" == 1 ]] || rm "$out/disk.img"
  cat "$out/inputs.txt" "$out/digests.txt"
}

# names FILE: the names a well-formed digest file lists, one a line.
names() {
  if grep -qvE '^[0-9a-f]{64}  [A-Za-z0-9._-]+$' "$1"; then
    echo "$1: malformed line" >&2
    return 1
  fi
  awk '{print $2}' "$1"
}

compare() {
  local a="$1" b="$2" f want failed=0 name x y
  want="$(printf '%s\n' "${artifacts[@]}")"
  for f in "$a" "$b"; do
    if [[ "$(names "$f")" != "$want" ]]; then
      echo "FAILED: $f does not list exactly: ${artifacts[*]}"
      return 1
    fi
  done
  for name in "${artifacts[@]}"; do
    x="$(awk -v n="$name" '$2 == n {print $1}' "$a")"
    y="$(awk -v n="$name" '$2 == n {print $1}' "$b")"
    if [[ "$x" == "$y" ]]; then
      echo "ok: $name $x"
    else
      echo "FAILED: $name $x != $y"
      failed=1
    fi
  done
  return "$failed"
}

self_test() {
  local work bad=0 name
  work="$(mktemp -d)"
  for name in "${artifacts[@]}"; do
    echo "$(printf '%s' "$name" | sha256sum | cut -d' ' -f1)  $name"
  done > "$work/good"
  sed '1s/^./g/' "$work/good" > "$work/malformed"
  sed '$s/^.\{8\}/00000000/' "$work/good" > "$work/changed"
  sed '1d' "$work/good" > "$work/missing"
  { cat "$work/good"; sed '1!d;s/[^ ]*$/extra/' "$work/good"; } > "$work/extra"
  : > "$work/empty"
  if compare "$work/good" "$work/good" > /dev/null; then
    echo "ok: equal digests accepted"
  else
    echo "FAILED: equal digests rejected"; bad=1
  fi
  for name in changed missing extra malformed empty; do
    if compare "$work/good" "$work/$name" > /dev/null 2>&1 ||
        compare "$work/$name" "$work/good" > /dev/null 2>&1; then
      echo "FAILED: $name digests accepted"; bad=1
    else
      echo "ok: $name digests rejected"
    fi
  done
  # The same broken file twice is not a match either.
  if compare "$work/empty" "$work/empty" > /dev/null 2>&1; then
    echo "FAILED: two empty files accepted"; bad=1
  else
    echo "ok: two empty files rejected"
  fi
  rm -rf "$work"
  return "$bad"
}

case "${1:-}" in
  build) shift; [[ $# -le 1 ]] || die "usage: build [OUT_DIR]"; build "$@" ;;
  compare) shift; [[ $# -eq 2 ]] || die "usage: compare DIGESTS_A DIGESTS_B"; compare "$@" ;;
  self-test) self_test ;;
  *) die "usage: os-repro.sh build [OUT_DIR] | compare DIGESTS_A DIGESTS_B | self-test" ;;
esac
