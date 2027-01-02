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
builds=(
  "fzkml-kernel x86_64-unknown-none dev"
  "fzkml-kernel x86_64-unknown-none release"
  "fzkml-boot-uefi x86_64-unknown-uefi dev"
  "fzkml-boot-uefi x86_64-unknown-uefi release"
  "fzkml-boot-bios x86_64-unknown-none dev"
  "fzkml-boot-bios x86_64-unknown-none release"
  "fzkml-init x86_64-unknown-none release"
  "fzkml-vfsd x86_64-unknown-none release"
  "fzkml-model-runtime x86_64-unknown-none release"
  "fzkml-test-files-client x86_64-unknown-none release"
  "fzkml-test-crash x86_64-unknown-none release"
  "fzkml-test-witness x86_64-unknown-none release"
  "fzkml-test-verify-stub x86_64-unknown-none release"
  "fzkml-test-verify-client x86_64-unknown-none release"
  "fzkml-test-verify-late x86_64-unknown-none release"
  "fzkml-test-verify-vectors x86_64-unknown-none release"
  "fzkml-test-hello x86_64-unknown-none release"
  "fzkml-test-echo x86_64-unknown-none release"
  "fzkml-test-runtime-init x86_64-unknown-none release"
  "fzkml-test-stub-efi x86_64-unknown-uefi dev"
  "fzkml-test-stub-boot x86_64-unknown-uefi dev"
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
cargo clippy -p fzkml-kernel --target x86_64-unknown-none --features qemu-test --locked -- -D warnings
cargo clippy -p fzkml-kernel --target x86_64-unknown-none --features deterministic-entropy --locked -- -D warnings
cargo clippy -p fzkml-test-stub-init --target x86_64-unknown-none --locked -- -D warnings

step "cargo clippy (UEFI loader and test stubs on x86_64-unknown-uefi)"
cargo clippy -p fzkml-boot-uefi -p fzkml-test-stub-efi -p fzkml-test-stub-boot --target x86_64-unknown-uefi --locked -- -D warnings
cargo clippy -p fzkml-boot-uefi --target x86_64-unknown-uefi --features qemu-test --locked -- -D warnings

step "cargo clippy (BIOS loader on x86_64-unknown-none)"
cargo clippy -p fzkml-boot-bios --target x86_64-unknown-none --locked -- -D warnings
cargo clippy -p fzkml-boot-bios --target x86_64-unknown-none --features qemu-test --locked -- -D warnings

# Libraries the kernel and loaders link (KOS-101 onward): lint and build
# them for the bare-metal target too. They produce no artifact.
guest_libs=(fzkml-abi fzkml-acpi fzkml-allocator fzkml-boot-info fzkml-cap fzkml-cpio fzkml-custody fzkml-elf fzkml-entropy fzkml-graph fzkml-ipc fzkml-klog fzkml-link fzkml-maps fzkml-memory fzkml-model-format fzkml-models fzkml-package fzkml-paging fzkml-pci fzkml-runtime fzkml-sched fzkml-supervise fzkml-syscall fzkml-tensor fzkml-update fzkml-verifyd fzkml-vfs fzkml-virtio)
for lib in "${guest_libs[@]}"; do
  step "cargo clippy ($lib on x86_64-unknown-none)"
  cargo clippy -p "$lib" --target x86_64-unknown-none --locked -- -D warnings
  for profile in dev release; do
    step "cargo build -p $lib --target x86_64-unknown-none --profile $profile"
    cargo build -p "$lib" --target x86_64-unknown-none --profile "$profile" --locked
  done
done

# fzkml-sync's interrupt-masking assembly only exists on this target.
step "cargo clippy (fzkml-sync on x86_64-unknown-none)"
cargo clippy -p fzkml-sync --target x86_64-unknown-none --locked -- -D warnings

step "cargo clippy (services on x86_64-unknown-none)"
cargo clippy -p fzkml-init -p fzkml-vfsd -p fzkml-model-runtime -p fzkml-test-model-client -p fzkml-test-crash -p fzkml-test-echo -p fzkml-test-files-client -p fzkml-test-hello \
  -p fzkml-test-runtime-init -p fzkml-test-verify-client \
  -p fzkml-test-verify-late -p fzkml-test-verify-stub -p fzkml-test-verify-vectors -p fzkml-test-witness \
  --target x86_64-unknown-none --locked -- -D warnings

step "acceptance checker tests (freestanding, boot milestones, dual boot, BootInfo, damaged images, BIOS hook)"
python3 -I tools/ci/test_acceptance.py
python3 -I tools/ci/test_dual_boot.py
python3 -I tools/ci/test_bootinfo_diff.py
python3 -I tools/ci/test_damage_image.py
python3 -I tools/ci/test_bios_hook.py

step "cargo test (host crates)"
cargo test --workspace --locked

step "models of proposed formats (docs/proposals)"
python3 -I tools/ci/test_boot_manifest.py
python3 -I tools/ci/test_tpm_eventlog.py

step "BootInfo golden fixtures (KOS-101)"
python3 -I tools/fixtures/boot_info_vectors.py check

step "Model vectors, from the Python reference (KOS-602 to KOS-604)"
python3 -I tools/ai/make_vectors.py check

step "ELF corpus (KOS-102)"
python3 -I tools/fixtures/elf_corpus.py check

step "Package corpus (KOS-708)"
python3 -I tools/fixtures/package_vectors.py check

step "the outcome of a round, to compare with (KOS-510)"
python3 -I tools/conformance/test_round_outcome.py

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
  ext=""
  [[ "$target" == *-uefi ]] && ext=".efi"
  # The BIOS loader is two flat binaries: the boot sector and stage 2.
  bins=("$pkg")
  [[ "$pkg" == fzkml-boot-bios ]] && bins=(fzkml-bios-stage1 fzkml-bios-stage2)
  for name in "${bins[@]}"; do
    cp "target/$target/$dir/$name$ext" "$out/$name-$target-$profile$ext"
  done
done

# KOS-311: only a kernel built for it has the test configuration's fixed seed.
step "no deterministic entropy in the kernels"
if grep -l "NOT FOR KEYS" "$out"/fzkml-kernel-*; then
  echo "a kernel built without deterministic-entropy has its seed" >&2
  exit 1
fi
# And the search would find it: a kernel built for tests has it.
CARGO_TARGET_DIR=target/deterministic cargo build -p fzkml-kernel \
  --target x86_64-unknown-none --features deterministic-entropy --locked
if ! grep -q "NOT FOR KEYS" target/deterministic/x86_64-unknown-none/debug/fzkml-kernel; then
  echo "the deterministic kernel lacks the seed this check looks for" >&2
  exit 1
fi
# A release build with the feature must fail, and for this reason.
refusal="$(mktemp)"
if CARGO_TARGET_DIR=target/deterministic cargo check --release -p fzkml-kernel \
    --target x86_64-unknown-none --features deterministic-entropy --locked 2> "$refusal"; then
  echo "a release kernel can be built with deterministic-entropy" >&2
  exit 1
fi
if ! grep -q "cannot be in a release build (KOS-311)" "$refusal"; then
  cat "$refusal" >&2
  echo "the release build with deterministic-entropy failed for another reason" >&2
  exit 1
fi
rm -f "$refusal"

# --- Kernel link layout -----------------------------------------------------
# The built kernel, parsed on the host with the loaders' own parser, must
# have the layout kernel/linker.ld promises: three PT_LOAD segments (text
# R+X, rodata R, data R+W) at the kernel base, entry at the start of text.
step "kernel link layout (fzkml-elf, dev and release)"
cargo run -q -p fzkml-elf --example kernel-layout --locked -- "$out"/fzkml-kernel-x86_64-unknown-none-*
# Negative controls: a valid ELF with the wrong entry, one with one segment,
# and a W+X one must each be refused.
for bad in valid-kernel valid-one-segment bad-18-rwx; do
  if cargo run -q -p fzkml-elf --example kernel-layout --locked -- \
      "crates/fzkml-elf/tests/corpus/$bad.elf"; then
    echo "kernel-layout accepted $bad.elf, which breaks the kernel layout" >&2
    exit 1
  fi
done

# --- Freestanding check ----------------------------------------------------
# The kernel and the UEFI loader must run with no host OS underneath: no
# program interpreter, dynamic section, host ABI note, undefined symbol or PE
# import. The BIOS stages are flat binaries with nothing to import.
step "freestanding check (kernel and UEFI loader, every profile)"
freestanding=()
for f in "$out"/fzkml-kernel-* "$out"/fzkml-boot-uefi-*; do
  freestanding+=("$f")
done
python3 -I tools/ci/freestanding.py "${freestanding[@]}"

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
