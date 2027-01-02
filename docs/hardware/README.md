# Hardware

This directory holds the records of the physical machines that FZKML OS
results are claimed on. A physical evidence record (ADR 0005) names a machine
ID from here, and an ID that has no record here cannot be cited.

| Record | Machine ID | Status |
|---|---|---|
| [`reference-x86_64.md`](reference-x86_64.md) | `ref-x86_64-01` | **Board chosen: Supermicro X11SCL-IF. Arrived, not measured yet** (KOS-003, [#4](https://github.com/FZKML/fzkml-os/issues/4)) |

The maintainer chose the board on 2026-12-22, and it has arrived. Until it is
measured and recorded, the physical gates stay blocked:

- KOS-111 ([#28](https://github.com/FZKML/fzkml-os/issues/28));
- KOS-112 ([#29](https://github.com/FZKML/fzkml-os/issues/29));
- KOS-318 ([#61](https://github.com/FZKML/fzkml-os/issues/61));
- KOS-411 ([#73](https://github.com/FZKML/fzkml-os/issues/73));
- KOS-512 ([#87](https://github.com/FZKML/fzkml-os/issues/87)).

The physical drivers, KOS-405 ([#67](https://github.com/FZKML/fzkml-os/issues/67))
and KOS-503 ([#78](https://github.com/FZKML/fzkml-os/issues/78)), need the
measured PCI IDs before they start. QEMU work continues regardless.

## Test matrix

[`test-matrix.md`](test-matrix.md) lists the mandatory boot tests (rows)
against support tiers T0 (QEMU Q35 with OVMF or SeaBIOS), T1 (the reference
board) and T2 (other machines listed here), with the performance measurement
plan. It is generated from the evidence records under `evidence/` by
`tools/matrix/test_matrix.py`, using the definition in
[`test-matrix.json`](test-matrix.json); the `test-matrix` workflow fails if
the committed file differs. A cell cannot be marked pass by hand (KOS-015).

## Machine-level acceptance

[`acceptance.md`](acceptance.md) says what CI checks on every build to show
the runtime boots without a host OS (freestanding image, one kernel digest on
both boot paths, ordered serial milestones), which evidence is host, emulator
or physical, and the plan for the lab.

## Lab checklist

[`lab-checklist.md`](lab-checklist.md) is the step-by-step procedure for the
bench, the firmware settings, the image and the two series of ten cold boots
(KOS-111, KOS-112). [`power-cut.md`](power-cut.md) is the procedure for power
cuts during commits (KOS-411).

## Selection criteria

**Must** criteria rule a board out. **Should** criteria decide between boards
that pass.

| # | Criterion | Why | How to check |
|---|---|---|---|
| M1 | x86-64 with long mode, NX and PAE | Loader CPU baseline (ADR 0004) | Any x86-64 CPU from the last fifteen years |
| M2 | Firmware setup is reachable, its settings can be read and changed, and its revision is visible | Every physical record states the firmware revision and the settings changed from default | Enter setup; find the revision string; check that boot order, Secure Boot, CSM and IOMMU (VT-d or AMD-Vi) can be set |
| M3 | **A legacy 16550-compatible UART at I/O port `0x3F8`**, on a COM port or header, or a BMC Serial-over-LAN that presents itself as that UART | The loaders and the kernel speak only to a port-I/O UART (ADR 0003, ADR 0004). A **USB serial adapter on the board side does not count**: USB is deferred (ADR 0001 D5), so there is no driver for it | Board manual: COM header or port. Under Linux: `ttyS0` with `port:000003F8` in `/proc/tty/driver/serial` |
| M4 | **A storage controller with a public specification and no firmware loaded by the host driver**: NVMe, or SATA in AHCI mode | The first physical block driver (KOS-405) | Controller can run in plain AHCI or NVMe mode. Intel VMD or RAID-only modes must be possible to switch off. Boards with only eMMC or UFS are excluded |
| M5 | **A wired Ethernet controller with a public datasheet and no firmware loaded by the host driver** | The first physical NIC driver (KOS-503) | Intel I210, I211, I219, I225 and I226 qualify: datasheets are public and Linux's `igb`, `e1000e` and `igc` drivers load no firmware files. Several Realtek RTL8125 and RTL8168 revisions do need firmware files under Linux, and their datasheets are not public. Wi-Fi-only boards are excluded |
| M6 | **Power can be cut and restored from outside, repeatably,** and the board can be set to power on when power returns | Power-failure tests (KOS-411, G4) and unattended cold boots | AC: a switched PDU. DC barrel input: a relay. Firmware setting "restore on AC power loss: power on" |
| M7 | Obtainable now by the owner, with a second unit plausibly obtainable | Spares, and multi-node gate G5 later | Supplier availability |
| S1 | Legacy boot (CSM) available | Physical BIOS path (KOS-112) on the same board. Otherwise a second board is needed (ADR 0001 U3) | Firmware setup option. Cannot be read from a running OS |
| S2 | IOMMU (Intel VT-d or AMD-Vi) with a DMAR or IVRS ACPI table | Any driver-isolation claim needs it (ADR 0002) | `/sys/firmware/acpi/tables/DMAR` or `IVRS` exists |
| S3 | Inspectable firmware (coreboot or open EDK II), or at least a documented update and recovery path | A smaller opaque TCB; recovery after a bad flash | Vendor documentation |
| S4 | No BMC, or a BMC that can be disabled; Intel ME or AMD PSP state documented | Management controllers are TCB that cannot be mitigated (ADR 0002) | Board manual; `lspci` |
| S5 | TPM 2.0 | Measured boot later (KOS-705) | Firmware setup; `/sys/class/tpm` |
| S6 | Headless; no discrete GPU needed | The first physical target is headless and CPU-only (ADR 0001 D5) | — |

S4 conflicts with one convenience. A BMC gives Serial-over-LAN and remote
power control, which satisfy M3 and M6 without extra parts, but it puts
another independent processor with DMA in the TCB. Either choice is
acceptable if the record states it.

## Kinds of board to consider

These are classes of board, not product recommendations. Nothing below has
been checked against a specific model or firmware revision. The owner checks
M1–M7 against the exact SKU and firmware revision before buying.

| Class | Typical strengths | Typical risks to check |
|---|---|---|
| **A. Small network appliance with coreboot firmware and Intel NICs** | Inspectable firmware; Intel I2xx NICs; serial console. A SeaBIOS payload gives legacy boot | Whether the console is a legacy UART or USB serial (M3); whether one firmware build offers both UEFI and legacy boot, or a payload swap is needed (which counts as a firmware change); storage interface |
| **B. Single-socket server or workstation board with a BMC** | Real COM port, Serial-over-LAN, IPMI power control, VT-d, Intel NICs, AHCI and NVMe; CSM on older generations | The BMC is in the TCB; noise and power draw; recent generations may drop CSM |
| **C. Industrial or embedded mini-ITX board with COM headers** | COM headers are standard; CSM is common; Intel NICs; long availability | Closed firmware (S3); check the storage mode and the NIC model per SKU |

**Recommended default:** a class B or C board that meets M1–M7, S1 and S2,
because it is the shortest route to both physical boot gates on one machine.
Choose class A if inspectable firmware matters more than having CSM on the
same board.

## Bill of materials

Prices are **unknown** and are filled in by the owner. No price or
availability here has been checked.

| Item | Purpose | Needed for | Required | Price |
|---|---|---|---|---|
| Reference board, plus CPU and RAM if sold separately | `ref-x86_64-01` | All physical gates | Yes | unknown |
| Boot SSD (NVMe, or SATA on AHCI), plus one spare | Boot media; G4 power-cut target | KOS-111, KOS-411 | Yes | unknown |
| Serial capture: a COM header cable or adapter for the board, a null-modem cable, and a USB-to-RS-232 adapter with an FTDI FT232R or Silicon Labs CP2102 chip on the capture host | Console capture (M3) | All physical gates | Yes, unless a BMC provides Serial-over-LAN | unknown |
| Power-cut fixture: a switched PDU (AC), or a relay module rated for the board's DC input current with a controller on the capture host | M6; unattended cold boots | KOS-111, KOS-411 | Yes | unknown |
| Capture host: any Linux machine, possibly an existing one | Records serial output and drives the power fixture | All physical gates | Yes | unknown |
| Two USB sticks | Image writing; firmware recovery medium | Recovery | Yes | unknown |
| Second board with CSM | Physical BIOS path, if the reference board has no CSM (S1) | KOS-112 | Only if S1 fails | unknown |
| Second and third reference boards, plus an isolated Ethernet switch | Multi-node gate G5 | KOS-511, KOS-512 | Later; not part of G0 | unknown |

## Lab rules for physical evidence

These apply to every physical record (ADR 0005), in addition to ADR 0001 D1:

- **The capture host only observes and controls power.** It is connected by
  serial, and to the power fixture.
  - For a run claiming independence (D1), the serial link carries
    **board-to-host traffic only**: TX and ground, with the board's RX not
    connected. The exception is a procedure that needs operator input, and the
    record then says so.
  - The capture host is not the build host, or it is disconnected from the
    build network for the run.
- **No network link to the build host.** Ethernet is unplugged, unless the
  gate needs a network. In that case it runs on an isolated switch with only
  the nodes under test (G5).
- **Boot media are written, verified by hash, then moved.** The image SHA-256
  is in the evidence record.
- **Firmware changes are recorded before the next run.** A firmware update or
  a changed setting is a new revision of the hardware record. Each evidence
  record cites the machine ID and the firmware revision in force when it ran.

## Making the record

1. Choose a board against the criteria above, and fill in the identity and
   owner fields in `reference-x86_64.md`.
2. Boot the board from a **Linux live USB**, for inspection only. Ubuntu
   24.04 desktop works, with `pciutils`, `dmidecode`, `ethtool`, `nvme-cli`
   and `mokutil` installed. This is a development tool (ADR 0001 D2), not part
   of any result.
3. Run, as root:

   ```bash
   sudo tools/hardware/collect-machine-record.sh /tmp/ref-x86_64-01
   ```

   The script only reads. It writes raw outputs and a `summary.md` that fills
   the measurable fields of the record. It redacts serial numbers, UUIDs and
   MAC addresses, because this repository is public. Check the raw files before
   committing them anyway.
4. Copy the summary values into `reference-x86_64.md`. Commit the raw outputs
   and the record made from them under
   `evidence/lab/ref-x86_64-01/r<revision>/machine/` ([lab checklist](lab-checklist.md), section 3).
5. Fill in by hand what no OS can read:
   - whether CSM is available;
   - settings changed from default;
   - the serial capture method;
   - the power-cut fixture;
   - the recovery medium;
   - the owner and how lab access works.

   Anything not measured stays `pending`.
