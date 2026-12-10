#!/usr/bin/env bash
# KOS-010: the os-build checks. Run by .github/workflows/os-build.yml and
# runnable locally from the repository root.
#
#   tools/ci/os-build.sh [OUT_DIR]
#
# Writes built artifacts, SHA256SUMS and versions.txt to OUT_DIR
# (default: target/os-build). When GITHUB_STEP_SUMMARY is set, a Markdown
# report is appended to it.
set -euo pipefail

out="${1:-target/os-build}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

# Freestanding and firmware builds: "package target profile".
# The UEFI loader joins the x86_64-unknown-uefi entries in KOS-104.
builds=(
  "fzkml-kernel x86_64-unknown-none dev"
  "fzkml-kernel x86_64-unknown-none release"
  "fzkml-test-stub-efi x86_64-unknown-uefi dev"
)
required_targets=(x86_64-unknown-none x86_64-unknown-uefi)

step() { printf '\n== %s\n' "$*"; }

# --- Toolchain --------------------------------------------------------------
channel="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)"
[[ -n "$channel" ]] || { echo "no channel in rust-toolchain.toml" >&2; exit 1; }

step "toolchain $channel (from rust-toolchain.toml)"
# With no argument, rustup installs the toolchain, components and targets
# named in rust-toolchain.toml.
rustup toolchain install
rustc_v="$(rustc -V)"
[[ "$rustc_v" == "rustc $channel "* ]] || {
  echo "active compiler is '$rustc_v', expected $channel" >&2
  exit 1
}
installed="$(rustup target list --installed)"
for t in "${required_targets[@]}"; do
  grep -qx "$t" <<<"$installed" || { echo "target $t not installed" >&2; exit 1; }
done

host="$(rustc -vV | sed -n 's/^host: //p')"
lld="$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld"

# --- Checks -----------------------------------------------------------------
step "cargo fmt --check"
cargo fmt --all --check

step "cargo clippy (host)"
cargo clippy --workspace --all-targets --locked -- -D warnings

step "cargo clippy (fzkml-kernel on x86_64-unknown-none)"
cargo clippy -p fzkml-kernel --target x86_64-unknown-none --locked -- -D warnings

# fzkml-sync's interrupt-masking assembly only exists on this target.
step "cargo clippy (fzkml-sync on x86_64-unknown-none)"
cargo clippy -p fzkml-sync --target x86_64-unknown-none --locked -- -D warnings

step "cargo test (host crates)"
cargo test --workspace --locked

# KOS-208: Loom models of IrqSpinLock and OnceCell. Release, as Loom
# recommends; its own target dir so the cfg does not invalidate the main one.
step "Loom models (fzkml-sync, --cfg loom)"
RUSTFLAGS="--cfg loom" CARGO_TARGET_DIR=target/loom \
  cargo test -p fzkml-sync --release --locked --test loom

# --- Cross-builds -----------------------------------------------------------
rm -rf "$out"
mkdir -p "$out"
for b in "${builds[@]}"; do
  read -r pkg target profile <<<"$b"
  step "cargo build -p $pkg --target $target --profile $profile"
  cargo build -p "$pkg" --target "$target" --profile "$profile" --locked
  dir="$profile"
  [[ "$profile" == dev ]] && dir=debug
  bin="target/$target/$dir/$pkg"
  ext=""
  [[ "$target" == *-uefi ]] && ext=".efi"
  cp "$bin$ext" "$out/$pkg-$target-$profile$ext"
done

# --- Record -----------------------------------------------------------------
(cd "$out" && sha256sum -- * > SHA256SUMS)
{
  echo "source: ${GITHUB_SHA:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}"
  echo "runner: ${ImageOS:-local} ${ImageVersion:-}"
  echo "rustup: $(rustup --version 2>/dev/null | head -1)"
  rustc -vV
  echo "cargo: $(cargo -V)"
  echo "rust-lld: $("$lld" -flavor gnu --version)"
  echo "host cc: $(cc --version | head -1)"
} > "$out/versions.txt"

step "SHA256SUMS"
cat "$out/SHA256SUMS"
step "versions"
cat "$out/versions.txt"

{
  echo "## os-build"
  echo
  echo "Untrusted CI build. These artifacts are not releases."
  echo
  echo "| Artifact | SHA-256 |"
  echo "|---|---|"
  while read -r sum name; do echo "| \`$name\` | \`$sum\` |"; done < "$out/SHA256SUMS"
  echo
  echo "<details><summary>Toolchain and linker versions</summary>"
  echo
  echo '```'
  cat "$out/versions.txt"
  echo '```'
  echo
  echo "</details>"
} >> "$summary"
