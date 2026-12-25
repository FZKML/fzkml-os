#!/usr/bin/env bash
# KOS-003: collect the measurable fields of a hardware record
# (docs/hardware/reference-x86_64.md) from a Linux live USB booted on the
# machine. Read-only: it writes nothing outside OUTPUT_DIR and changes no
# firmware, disk or network setting.
#
#   sudo tools/hardware/collect-machine-record.sh OUTPUT_DIR
#
# Output:
#   OUTPUT_DIR/raw/*        raw command outputs, redacted
#   OUTPUT_DIR/summary.md   the record fields this script can fill
#   OUTPUT_DIR/SHA256SUMS   hashes of everything above
#
# This repository is public, so serial numbers, UUIDs, asset tags and MAC
# addresses are redacted. Read the raw files before committing them anyway.
# A tool that is missing leaves its fields `pending`; nothing is guessed.
set -euo pipefail

out="${1:?usage: collect-machine-record.sh OUTPUT_DIR}"
if [[ "$(id -u)" != 0 ]]; then
  echo "run as root: dmidecode and parts of sysfs need it" >&2
  exit 2
fi
raw="$out/raw"
mkdir -p "$raw"

have() { command -v "$1" >/dev/null 2>&1; }

redact() {
  sed -E \
    -e 's/^([[:space:]]*(Serial Number|UUID|Asset Tag|Device Serial Number|Serial|SN|sn|Part Serial)[[:space:]]*:).*/\1 [redacted]/' \
    -e 's/([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}/[mac-redacted]/g' \
    -e 's/([0-9A-Fa-f]{2}-){7}[0-9A-Fa-f]{2}/[serial-redacted]/g'
}

missing=()
# capture FILE COMMAND...: run COMMAND, keep redacted output in raw/FILE.
capture() {
  local file="$1"
  shift
  if have "$1"; then
    { "$@" 2>&1 || true; } | redact >"$raw/$file"
  else
    missing+=("$1")
    echo "pending: $1 is not installed" >"$raw/$file"
  fi
}

# dmi FIELD: one /sys/class/dmi/id value, or `pending`.
dmi() {
  local f="/sys/class/dmi/id/$1"
  if [[ -r "$f" ]] && [[ -n "$(tr -d '[:space:]' <"$f")" ]]; then
    tr -s '[:space:]' ' ' <"$f" | sed 's/ $//'
  else
    echo pending
  fi
}

# --- raw outputs ------------------------------------------------------------
capture dmidecode.txt dmidecode -t bios -t system -t baseboard -t processor -t memory
capture lspci-nn.txt lspci -nn
capture lspci-nnvv.txt lspci -nnvv
capture lsblk.txt lsblk -d -o NAME,TRAN,MODEL,REV,SIZE,ROTA,TYPE
capture lsblk.json lsblk -J -d -o NAME,TRAN,MODEL,REV,SIZE,ROTA,TYPE
capture os-release.txt cat /etc/os-release
capture uname.txt uname -srvm
awk 'NR==1,/^$/' /proc/cpuinfo | redact >"$raw/cpuinfo-cpu0.txt"
grep -E '^MemTotal' /proc/meminfo >"$raw/meminfo.txt" || true
ls -1 /sys/firmware/acpi/tables 2>/dev/null >"$raw/acpi-tables.txt" || echo "pending: no ACPI table directory" >"$raw/acpi-tables.txt"
cat /proc/tty/driver/serial 2>/dev/null >"$raw/serial.txt" || echo "pending: /proc/tty/driver/serial unreadable" >"$raw/serial.txt"

# Whether each disk may hold a completed write in a volatile cache: power-cut
# results (KOS-411) mean nothing without it.
for f in /sys/block/*/queue/write_cache; do
  [[ -r "$f" ]] || continue
  disk="${f#/sys/block/}"
  echo "${disk%%/*}: $(cat "$f")"
done >"$raw/write-cache.txt"
[[ -s "$raw/write-cache.txt" ]] || echo "no block devices" >"$raw/write-cache.txt"

# Which devices the IOMMU can tell apart. Empty when it is off or absent.
for d in /sys/kernel/iommu_groups/*/devices/*; do
  [[ -e "$d" ]] || continue
  group="${d#/sys/kernel/iommu_groups/}"
  echo "group ${group%%/*}: ${d##*/} [$(sed 's/^0x//' "$d/vendor"):$(sed 's/^0x//' "$d/device")]"
done | sort -V >"$raw/iommu-groups.txt"
[[ -s "$raw/iommu-groups.txt" ]] || echo "no IOMMU groups: the IOMMU is off or absent" >"$raw/iommu-groups.txt"

if have nvme; then
  : >"$raw/nvme.txt"
  for dev in /dev/nvme[0-9]; do
    [[ -e "$dev" ]] || continue
    { echo "== $dev"; nvme id-ctrl "$dev" 2>&1 | grep -E '^(vid|ssvid|mn|fr) ' || true; } >>"$raw/nvme.txt"
  done
  [[ -s "$raw/nvme.txt" ]] || echo "no NVMe controllers" >"$raw/nvme.txt"
else
  missing+=(nvme)
  echo "pending: nvme-cli is not installed" >"$raw/nvme.txt"
fi

if have ethtool; then
  : >"$raw/ethtool.txt"
  for nic in /sys/class/net/*; do
    name="$(basename "$nic")"
    [[ "$name" == lo || ! -e "$nic/device" ]] && continue
    { echo "== $name"; ethtool -i "$name" 2>&1 || true; } | redact >>"$raw/ethtool.txt"
  done
  [[ -s "$raw/ethtool.txt" ]] || echo "no wired NICs with a device" >"$raw/ethtool.txt"
else
  missing+=(ethtool)
  echo "pending: ethtool is not installed" >"$raw/ethtool.txt"
fi

if [[ -d /sys/firmware/efi ]]; then boot_mode="UEFI"; else boot_mode="legacy BIOS"; fi
if have mokutil; then
  sb="$(mokutil --sb-state 2>&1 | head -1)"
else
  missing+=(mokutil)
  sb="pending (mokutil not installed)"
fi
[[ "$boot_mode" == "legacy BIOS" ]] && sb="n/a (booted in legacy mode)"

# --- derived fields ---------------------------------------------------------
cpu_field() { sed -n "s/^$1[[:space:]]*: //p" "$raw/cpuinfo-cpu0.txt" | head -1; }
or_pending() { if [[ -n "$1" ]]; then echo "$1"; else echo pending; fi; }

pci_class() {
  # PCI devices whose class line matches $1, as "name [vvvv:dddd]";
  # `pending` without lspci output, `none found` when nothing matches.
  if grep -q '^pending:' "$raw/lspci-nn.txt"; then
    echo pending
    return
  fi
  local found
  found="$({ grep -E "$1" "$raw/lspci-nn.txt" || true; } |
    sed -E 's/^[0-9a-f:.]+ //' | paste -sd ';' - | sed 's/;/; /g')"
  echo "${found:-none found}"
}

iommu="none found"
grep -qx DMAR "$raw/acpi-tables.txt" && iommu="DMAR present (Intel VT-d)"
grep -qx IVRS "$raw/acpi-tables.txt" && iommu="IVRS present (AMD-Vi)"
grep -q pending "$raw/acpi-tables.txt" && iommu="pending"

tpm="none found"
if [[ -r /sys/class/tpm/tpm0/tpm_version_major ]]; then
  tpm="TPM $(cat /sys/class/tpm/tpm0/tpm_version_major).x"
fi

mgmt="$(pci_class 'MEI|HECI|Management Engine|ASPEED|Platform Security|PSP|IPMI')"
if ls /dev/ipmi* >/dev/null 2>&1; then
  case "$mgmt" in
    "none found" | pending) mgmt="IPMI device present" ;;
    *) mgmt="$mgmt; IPMI device present" ;;
  esac
fi

uarts="$({ grep -E 'uart:' "$raw/serial.txt" 2>/dev/null || true; } | { grep -v 'uart:unknown' || true; } |
  sed -E 's/^([0-9]+): uart:([^ ]+) port:([0-9A-F]+) irq:([0-9]+).*/ttyS\1 \2 port 0x\3 irq \4/' |
  sed -E 's/port 0x0*([0-9A-F])/port 0x\1/' | paste -sd ';' - | sed 's/;/; /g')"
grep -q pending "$raw/serial.txt" && uarts="pending"

ram="$(awk '/MemTotal/ {printf "%.1f GiB visible to Linux", $2/1048576}' "$raw/meminfo.txt")"

cat >"$out/summary.md" <<SUMMARY
# Collected record fields

Collected by \`tools/hardware/collect-machine-record.sh\` on $(date -u +%Y-%m-%dT%H:%M:%SZ)
from a live system booted in **$boot_mode** mode ($(sed -n 's/^PRETTY_NAME=//p' "$raw/os-release.txt" | tr -d '"'), kernel $(cat "$raw/uname.txt")).
The live system is an inspection tool only (ADR 0001 D2).

| Record field | Value |
|---|---|
| System vendor and product | $(dmi sys_vendor) / $(dmi product_name) |
| Board vendor and model | $(dmi board_vendor) / $(dmi board_name) ($(dmi board_version)) |
| Firmware vendor, version and date | $(dmi bios_vendor) / $(dmi bios_version) / $(dmi bios_date) |
| Secure Boot state (this boot) | $sb |
| CPU model | $(or_pending "$(cpu_field 'model name')") |
| Family, model and stepping | $(or_pending "$(cpu_field 'cpu family')/$(cpu_field 'model')/$(cpu_field 'stepping')") |
| Microcode revision | $(or_pending "$(cpu_field microcode)") |
| Logical CPUs present | $(grep -c '^processor' /proc/cpuinfo) |
| RAM | $(or_pending "$ram") (installed modules: see raw/dmidecode.txt) |
| Storage controller(s) | $(or_pending "$(pci_class 'SATA controller|Non-Volatile memory controller|RAID bus controller|SCSI storage controller|IDE interface|Mass storage controller')") |
| Ethernet controller(s) | $(or_pending "$(pci_class 'Ethernet controller')") |
| Other network controllers | $(or_pending "$(pci_class 'Network controller')") |
| IOMMU | $iommu |
| TPM | $tpm |
| Management controllers | $(or_pending "$mgmt") |
| Serial ports (UARTs Linux found) | $(or_pending "$uarts") |

Still to be filled by hand: legacy (CSM) boot availability, settings changed
from default, power restore after AC loss, console redirection, serial path
to the capture host, power-cut fixture, boot and recovery media, owner.
Boot-device model and firmware: raw/nvme.txt and raw/lsblk.txt. Disk write
caches: raw/write-cache.txt. IOMMU groups: raw/iommu-groups.txt. NIC driver and
NVM version: raw/ethtool.txt.
SUMMARY

if ((${#missing[@]})); then
  printf '\nMissing tools (their fields stay pending): %s\n' \
    "$(printf '%s\n' "${missing[@]}" | sort -u | paste -sd ' ' -)" >>"$out/summary.md"
fi

sums="$(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum)"
printf '%s\n' "$sums" >"$out/SHA256SUMS"
echo "wrote $out/summary.md"
