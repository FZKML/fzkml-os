#!/usr/bin/env bash
# Install the QEMU and firmware packages pinned in tools/qemu/pins.json, on
# an Ubuntu runner. Shared by the os-qemu and os-kernel workflows.
set -euo pipefail
cargo build -p fzkml-qemu --locked
packages="$(target/debug/fzkml-qemu apt-packages)"
echo "Installing: $packages"
sudo apt-get update -q
# shellcheck disable=SC2086 # word list of package=version specs
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends $packages
