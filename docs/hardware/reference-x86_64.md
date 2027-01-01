# Reference machine `ref-x86_64-01`

Status: **board chosen and arrived, not measured.** The maintainer chose the
**Supermicro X11SCL-IF** on 2026-12-22 and reported its arrival on
2026-12-23. Nothing has been read from the machine yet. This record is the KOS-003
([#4](https://github.com/FZKML/fzkml-os/issues/4)) deliverable. Its acceptance
test is a record that names:

- the board;
- its firmware revision;
- the PCI IDs of its storage controller and NIC;
- the capture method;
- the owner.

The board, its test owner and its location are decided. Every measured field
below still reads `pending`.
**Nothing here has been guessed.** A field changes from `pending` only when it
has been measured on the board, or decided by the owner. What the vendor
publishes is kept apart, under "Published claims to check": it is not a
measurement, and no evidence record may cite it.

Selection criteria, the bill of materials and the lab rules are in
[`README.md`](README.md).

The **Source** column says how each value is obtained:

- `script` means `tools/hardware/collect-machine-record.sh`, run on the board
  from a Linux live USB;
- `setup` means read from the firmware setup screens;
- `owner` means decided or reported by the owner.

## Published claims to check

Collected on 2026-12-22 from **search-result summaries** of the pages linked
here. The pages themselves could not be opened from the development
environment, and nobody has read the manual for this record. Check each row in
the manual (MNL-2088, chapters 1, 2 and 4), then on the board, which has arrived.

| Criterion | Published claim | Source | State |
|---|---|---|---|
| M1 CPU | LGA1151; Xeon E-2100/E-2200, and 8th and 9th generation Core i3, Pentium and Celeron; up to 95 W. E-2200 and 9th generation parts need BIOS 1.0b or later | [product page][product] | To confirm. Choose the CPU with the board's BIOS revision in mind |
| M2 firmware settings | BIOS setup, entered with Delete | [manual][manual] | To confirm: revision string, IOMMU setting |
| M3 UART at `0x3F8` | One COM header (serial port 1), configured under "Super IO Configuration" | [product page][product], [manual][manual] | **Not confirmed:** I/O address and IRQ, and the header's pinout |
| M4 storage | Four SATA ports on the Intel C242 chipset; one M.2 2280 M-key slot, SATA or PCIe 3.0 x4 | [product page][product] | **Not confirmed:** that SATA can run in AHCI mode, and that NVMe is not behind a RAID remapping option |
| M5 Ethernet | Two Intel I210 ports | [product page][product] | To confirm: exact part and PCI ID |
| M6 power restore | — | — | **Not found.** Look for "Restore on AC Power Loss" |
| M7 obtainable | One distributor lists the board as end of life | [SHI][shi] | One unit obtained. **Risk:** a replacement may be hard to find; a second unit is the maintainer's decision |
| S1 legacy boot | "Boot Mode Select" offers Legacy, UEFI and Dual | [manual][manual] | To confirm. If it holds, no second board is needed for KOS-112 |
| S2 IOMMU | — | — | **Not found** for this board. Needs VT-d in the chosen CPU as well |
| S3 firmware | Vendor firmware | — | Not inspectable. Recovery procedure to be read from the manual |
| S4 management controller | ASPEED AST2500 BMC, with its own network port | [product page][product] | In the TCB (ADR 0002). **Not found:** whether it can be disabled |
| S5 TPM | A TPM header; no module included as far as the sources say | [manual][manual] | To confirm: module type |
| S6 headless | Graphics from the BMC | [product page][product] | Met if the claim holds |
| Memory | Two DDR4 ECC UDIMM slots. Manual revision 1.1 says 64 GB, revision 1.0 says 32 GB | [manual][manual] | Sources differ by revision |

The board was obtained before these rows were checked. If M3, M4 or M6 turns
out not to hold, it fails a **must** criterion, and the choice goes back to the
maintainer. Measure those three first.

[product]: https://www.supermicro.com/en/products/motherboard/x11scl-if
[manual]: https://www.supermicro.com/manuals/motherboard/X11/MNL-2088.pdf
[shi]: https://www.shi.com/product/35418551/SUPERMICRO-X11SCL-IF

## Owner and access

| Field | Value | Source |
|---|---|---|
| Test owner (named person) | GitHub `guillaumelauzier`, as reported on 2026-12-23 | owner |
| Location of the lab | Maintainer's lab, as stated on 2026-12-23 | owner |
| How others request a run | pending | owner |
| Decision date | 2026-12-22 (board model only) | owner |

## Identity

| Field | Value | Source |
|---|---|---|
| Selection class (README, A/B/C) | B (single-socket server board with a BMC) | owner |
| System vendor and product | pending | script (`/sys/class/dmi/id`) |
| Board vendor and model | Chosen: Supermicro X11SCL-IF. Board revision and confirmation on the machine: pending | owner; script |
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
| 1 | 2026-12-22 | Board model chosen by the maintainer; published claims listed for checking; nothing measured | — |
| 2 | 2026-12-23 | Arrival, test owner and location recorded as the owner reported them; nothing measured | — |
