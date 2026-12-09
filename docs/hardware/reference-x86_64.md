# Reference machine `ref-x86_64-01`

Status: **pending: no board has been named.** This record is the KOS-003
([#4](https://github.com/FZKML/fzkml-os/issues/4)) deliverable. Its acceptance
test is a record that names:

- the board;
- its firmware revision;
- the PCI IDs of its storage controller and NIC;
- the capture method;
- the owner.

None of those has been decided or measured yet, so every field below reads
`pending`. **Nothing here has been guessed.** A field changes from `pending`
only when it has been measured on the board, or decided by the owner.

Selection criteria, the bill of materials and the lab rules are in
[`README.md`](README.md).

The **Source** column says how each value is obtained:

- `script` means `tools/hardware/collect-machine-record.sh`, run on the board
  from a Linux live USB;
- `setup` means read from the firmware setup screens;
- `owner` means decided or reported by the owner.

## Owner and access

| Field | Value | Source |
|---|---|---|
| Test owner (named person) | pending | owner |
| Location of the lab | pending | owner |
| How others request a run | pending | owner |
| Decision date | pending | owner |

## Identity

| Field | Value | Source |
|---|---|---|
| Selection class (README, A/B/C) | pending | owner |
| System vendor and product | pending | script (`/sys/class/dmi/id`) |
| Board vendor and model | pending | script |
| Criteria met (M1–M7, S1–S6) | pending | owner, from the values below |

## Firmware

A firmware update or a changed setting creates a new revision of this record.
Evidence records cite the revision in force when they ran.

| Field | Value | Source |
|---|---|---|
| Firmware vendor, version and date | pending | script (`/sys/class/dmi/id/bios_*`) |
| Firmware type (vendor UEFI, coreboot with a named payload, other) | pending | owner, setup |
| UEFI boot available | pending | setup |
| Legacy (CSM) boot available | pending. If not, a second board is needed for KOS-112 (ADR 0001 U3) | setup |
| Secure Boot state used for runs | pending. Must be off: the v1 loader is unsigned (ADR 0004) | setup; script (`mokutil`) |
| Settings changed from default | pending | setup |
| Power restore after AC loss | pending. Must be "power on" (M6) | setup |
| Console redirection to COM1 | pending | setup |

## CPU and memory

| Field | Value | Source |
|---|---|---|
| CPU model | pending | script (`/proc/cpuinfo`) |
| Family, model and stepping | pending | script |
| Microcode revision | pending | script |
| Cores and threads present, and cores used | pending present; **1 used** until SMP (KOS-211) | script; ADR 0001 D5 |
| RAM installed | pending | script (`dmidecode -t memory`) |

## Devices

Every DMA-capable device is listed, because each one is in the TCB until
IOMMU isolation is evidenced (ADR 0002).

| Field | Value | Source |
|---|---|---|
| Storage controller(s): PCI `vendor:device`, mode (AHCI or NVMe) | pending | script (`lspci -nn`) |
| Boot device: model and firmware revision | pending | script (`nvme id-ctrl`, `lsblk`) |
| Ethernet controller(s): PCI `vendor:device`, driver, NVM version | pending | script (`lspci -nn`, `ethtool -i`) |
| Other DMA-capable PCI devices | pending | script (`lspci -nn`) |
| Firmware the host must load for the storage controller or NIC | pending. M4 and M5 require none | owner, from the device documentation |
| IOMMU (DMAR or IVRS table) | pending | script (`/sys/firmware/acpi/tables`) |
| TPM | pending | script (`/sys/class/tpm`) |
| Management controllers (Intel ME/CSME, AMD PSP, BMC) and their state | pending | script (`lspci`, `/dev/ipmi*`); setup |

## Capture and power

| Field | Value | Source |
|---|---|---|
| Serial port used: UART I/O address and IRQ | pending. Must be `0x3F8` (M3) | script (`/proc/tty/driver/serial`) |
| Serial path to the capture host: header or port, cable, adapter chipset | pending | owner |
| Serial settings | 115200 8N1, the rate the loaders and the kernel will program | fixed |
| Independence runs: board RX disconnected | pending (README, lab rules) | owner |
| Power-cut fixture: type, model, how it is controlled | pending | owner |
| Minimum off time between cuts | pending; to be measured | owner |
| Capture host: OS, and its role (observe and power only) | pending | owner |

## Media and recovery

| Field | Value | Source |
|---|---|---|
| Boot medium (device the image is written to) | pending | owner |
| Recovery medium and procedure (firmware recovery, re-imaging) | pending | owner |
| Spare boot medium | pending | owner |

## Device firmware redistribution

Recommended default, from ADR 0001 U4: **no device firmware is redistributed
in FZKML images.** Choosing a storage controller and NIC that need no
host-loaded firmware (M4, M5) keeps this decision empty. If the chosen board
needs a blob, its licence is checked and recorded in
`compliance/dependencies.toml` before any image contains it.

| Field | Value | Source |
|---|---|---|
| Blobs needed by the chosen devices | pending | owner |
| Decision | pending (recommended default: none) | owner |

## Second board for the BIOS path

Needed only if legacy boot is unavailable above.

| Field | Value | Source |
|---|---|---|
| Needed | pending | follows from the CSM field |
| Machine ID | `ref-x86_64-bios-01`, reserved | — |
| Record | Created as `reference-x86_64-bios.md` if needed | owner |

## Revisions

| Revision | Date | Change | Raw outputs |
|---|---|---|---|
| 0 | — | Template; no board named | — |
