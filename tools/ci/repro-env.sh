# shellcheck shell=bash
# Source this from the repository root before building anything whose digest
# is recorded (KOS-113). It makes the kernel and the loaders come out
# byte-identical whatever the checkout path, cargo home and rustup home:
#
# - absolute paths are remapped, because rustc embeds them in panic locations
#   and debug info;
# - the UEFI loader is linked without a PDB reference and with a
#   content-derived timestamp (/Brepro);
# - the kernel is stamped with the checked-out commit;
# - incremental compilation is off, because it splits crates into different
#   codegen units. CI turns it off and a developer's machine does not.
#
# tools/ci/os-repro.sh (KOS-704) checks the release build across two runners;
# this is the debug, qemu-test build that the G1 runs boot.
#
# The flags add to the target flags in .cargo/config.toml. A RUSTFLAGS
# variable would replace those, so it is cleared, and so are the variables that
# override the profiles in Cargo.toml.
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS "${!CARGO_PROFILE_@}"
export CARGO_INCREMENTAL=0
_remap="--remap-path-prefix=$PWD=/fzkml-os --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$(rustc --print sysroot)=/rust"
export CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS="$_remap"
export CARGO_TARGET_X86_64_UNKNOWN_UEFI_RUSTFLAGS="$_remap -Clink-arg=/Brepro -Clink-arg=/DEBUG:NONE"
unset _remap
export FZKML_SOURCE_REV="${FZKML_SOURCE_REV:-$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)}"

# Build the kernel and both loaders as the G1 runs boot them (qemu-test).
repro_build() {
  cargo build -p fzkml-kernel --target x86_64-unknown-none --features qemu-test --locked
  cargo build -p fzkml-boot-uefi --target x86_64-unknown-uefi --features qemu-test --locked
  cargo build -p fzkml-boot-bios --target x86_64-unknown-none --features qemu-test --locked
}

# The built files, relative to the cargo target directory.
# shellcheck disable=SC2034 # used by the scripts that source this
repro_files=(
  x86_64-unknown-none/debug/fzkml-kernel
  x86_64-unknown-uefi/debug/fzkml-boot-uefi.efi
  x86_64-unknown-none/debug/fzkml-bios-stage1
  x86_64-unknown-none/debug/fzkml-bios-stage2
)
