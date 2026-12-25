#!/usr/bin/env bash
# KOS-113: the kernel and loader digests do not depend on where they are
# built. Builds the tracked files twice, here and in a copy at another path
# with another cargo home, and compares the results. Run by
# tools/ci/os-image.sh and runnable locally from the repository root.
#
#   tools/ci/repro.sh [OUT_FILE]     (OUT_FILE gets the digests)
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
home="${CARGO_HOME:-$HOME/.cargo}"

FZKML_SOURCE_REV="$(git rev-parse --short=12 HEAD)"
export FZKML_SOURCE_REV

build() { # build DIR CARGO_HOME TARGET_DIR DIGESTS
  (
    cd "$1"
    export CARGO_HOME="$2" CARGO_TARGET_DIR="$3"
    # shellcheck source=tools/ci/repro-env.sh
    source tools/ci/repro-env.sh
    repro_build
    cd "$CARGO_TARGET_DIR"
    sha256sum "${repro_files[@]}"
  ) > "$4"
}

mkdir -p "$work/another/checkout/path" "$work/another-cargo-home"
git ls-files -z | tar --null -T - -cf - | tar -xf - -C "$work/another/checkout/path"
cargo fetch --locked
[[ ! -d "$home/registry" ]] || cp -r "$home/registry" "$work/another-cargo-home/registry"

build "$PWD" "$home" "$PWD/target/repro" "$work/here"
# The second build also starts from an environment that asks for other codegen
# settings, which repro-env.sh must override.
export CARGO_INCREMENTAL=1 CARGO_PROFILE_DEV_OPT_LEVEL=1
build "$work/another/checkout/path" "$work/another-cargo-home" "$work/target" "$work/there"

echo "source $FZKML_SOURCE_REV"
cat "$work/here"
if ! diff "$work/here" "$work/there"; then
  echo "FAILED: digests depend on the build location" >&2
  exit 1
fi
echo "ok: same digests from two checkout paths and two cargo homes"
[[ $# -eq 0 ]] || { echo "source $FZKML_SOURCE_REV"; cat "$work/here"; } > "$1"
