# Lab checklist: first physical boots

For the first runs on `ref-x86_64-01`, a Supermicro X11SCL-IF chosen by the
maintainer: KOS-111 ([#28](https://github.com/FZKML/fzkml-os/issues/28),
UEFI) and KOS-112 ([#29](https://github.com/FZKML/fzkml-os/issues/29), legacy
BIOS). Section 8 is the later run of the verifier with the build machine
disconnected, KOS-317 ([#60](https://github.com/FZKML/fzkml-os/issues/60)).

**Nothing on this page has been measured.** It is a procedure. Measured values
go into [`reference-x86_64.md`](reference-x86_64.md); a box is ticked in the
copy of this list that belongs to a session, not here. The lab rules in
[`README.md`](README.md) apply to every step.

What is measured ends in two kinds of machine-readable record, which
`tools/hardware/records.py` writes and checks:

| Record | Schema | Holds |
|---|---|---|
| Machine | [`lab-machine-v1.json`](../../schemas/lab-machine-v1.json) | Identity, firmware, PCI inventory, serial ports, disks, settings and bench, at one firmware revision |
| Session | [`lab-session-v1.json`](../../schemas/lab-session-v1.json) | One series of cold boots: every boot, the image and kernel digests, the read-backs, what was connected |

The checker computes every digest and judges every boot again from the files
beside the record. A value that was not measured is `null`, and blocks the run
that needs it.

## 1. Before anything else

The board has arrived. Any "no" here still goes back to the maintainer, before
time is spent on the bench.

- [ ] A named test owner, a location, and how others request a run.
- [ ] The manual says the COM header can be set to I/O address `0x3F8` (M3).
- [ ] SATA can run in AHCI mode, and NVMe is not behind a RAID remapping
      option (M4).
- [ ] The firmware can power the board on when AC power returns (M6).
- [ ] The CPU is on the support list for the BIOS revision the board ships
      with, and it has VT-d.
- [ ] Legacy boot is offered (S1). If not, see section 9.
- [ ] A second unit can be had (M7). One distributor lists the board as end of
      life.

## 2. Bench

- [ ] Board, CPU, ECC memory, power supply, cooler.
- [ ] **Two dedicated test disks**, new or wiped, labelled `FZKML TEST: WILL BE
      ERASED`. No other disk is ever connected to the board.
- [ ] Two USB sticks: one for the image, one for firmware recovery.
- [ ] COM header cable, null-modem cable, USB-to-RS-232 adapter on the capture
      host. Record the adapter's chip.
- [ ] Power fixture that cuts AC (switched PDU). Record its model.
- [ ] Capture host: Linux with Python 3.11 or later. It is not the build host.

## 3. Record the machine

Boot a Linux live USB, for inspection only, and run:

```bash
sudo tools/hardware/collect-machine-record.sh /tmp/ref-x86_64-01
```

| Item | Where it comes from |
|---|---|
| Board and CPU identity, microcode, memory | `summary.md`, `raw/dmidecode.txt`. Compare with the label on the board |
| Firmware version and date | `summary.md`, and the setup screen. They must agree |
| Serial port address and IRQ | `raw/serial.txt`: the port in use must read `port:000003F8` |
| Storage controller and NIC PCI IDs | `raw/lspci-nn.txt`. These IDs decide what #67 and #78 implement; no driver starts from the product page |
| Disk write cache | `raw/write-cache.txt`. #73 reports results against this setting |
| TPM | `raw/`, `summary.md`: version, or "none found". Absent is a valid answer; nothing uses it yet |
| PCI inventory | `raw/lspci-nnvv.txt`: every function, its class, IDs, revision and driver |
| VT-d | `summary.md`: a DMAR table, once VT-d is switched on in setup |
| DMA-capable devices | `raw/iommu-groups.txt` and `raw/lspci-nnvv.txt` (`BusMaster+`), the BMC's included |

Write the machine record. Use the number of the revision row that this
measurement adds to `reference-x86_64.md`:

```bash
python3 tools/hardware/records.py machine /tmp/ref-x86_64-01 --machine-id ref-x86_64-01 --revision 2
```

It lists what is still empty. After section 4, fill `setup` and `bench` in
`machine.json`, and check it:

```bash
python3 tools/hardware/records.py check /tmp/ref-x86_64-01/machine.json --firmware uefi --qualify
```

- [ ] It qualifies for `uefi`; for `legacy-bios` before section 7.
- [ ] Every raw file read for serial numbers, MAC addresses and UUIDs the
      script missed (`check` refuses the usual forms), then the whole folder
      committed as `evidence/lab/ref-x86_64-01/r2/machine/`.
- [ ] `reference-x86_64.md` filled in, with a new revision row.

**DMA trust.** A DMAR table shows that the hardware can isolate devices, not
that FZKML OS does so. Until the kernel programs the IOMMU, every device that
can do DMA is trusted, and so is the driver that controls it, even when the
driver is a user-space process.

## 4. Firmware settings

Enter setup with Delete at power-on. Change only these. Write down each value
found and each value set: they go into `setup.changed`. The names below are
ours; use the ones on the screen, and take a photo of each page.

- [ ] Load defaults first, and note the revision.
- [ ] Secure Boot off: the loader is unsigned (ADR 0004).
- [ ] COM1 enabled at `0x3F8`, IRQ 4. Speed is set by the loader and the
      kernel: 115200 baud, 8 data bits, no parity, 1 stop bit, no flow control.
- [ ] Serial-over-LAN off, if it can be: it may share this port.
- [ ] **Console redirection off** for the counted boots. With it on, the
      firmware may repeat the guest's output on the same port, and the checker
      then sees every milestone twice.
- [ ] SATA in AHCI mode; no RAID, no remapping. The machine record must then
      show PCI class `0106`, interface `01`.
- [ ] Which boot modes the screen offers (`uefi_boot`, `legacy_boot`). If
      there is no legacy mode, see section 9.
- [ ] Restore on AC power loss: power on.
- [ ] VT-d on.
- [ ] Boot order: the USB stick only. Network boot off.
- [ ] BMC: its network port unplugged. Note whether it can be disabled.

**Power loss.** Cut AC with the board idle in setup, wait, and restore it.
Repeat with shorter waits to find the shortest off time after which the board
always comes back from a cold start. Record it as `shortest_off_seconds`, and
use at least twice that as `off_seconds`. A restart button, a reset or a
"reboot" is never a cold boot.

## 5. The image

The lab boots only the bytes CI built from a commit on `main`. Images are not
uploaded, and do not need to be: the build is reproducible.

On the build host, in a clean checkout of that commit:

```bash
REPRO_KEEP_IMAGE=1 tools/ci/os-repro.sh build
```

- [ ] `target/os-repro/digests.txt` equals the digests in the summary of the
      `os-repro` run on `main` for the same commit. If one line differs, stop.
- [ ] The run's link and the commit are written down.

Copy `target/os-repro/` to the capture host. Find the stick by its stable name,
with only that stick plugged in:

```bash
ls -l /dev/disk/by-id/ | grep usb
```

Writing **erases the device you name**. Check its size and model against the
stick in your hand, then:

```bash
sudo dd if=disk.img of=/dev/disk/by-id/usb-NAME bs=4M conv=fsync status=progress
```

Read it back. The digest must be that of `disk.img`:

```bash
sudo head -c "$(stat -c %s disk.img)" /dev/disk/by-id/usb-NAME | sha256sum
```

- [ ] The read-back digest matches.
- [ ] Repeat the read-back after the ten boots: nothing should have written to
      the stick.

## 6. Ten cold boots, UEFI (KOS-111)

- [ ] Ethernet and BMC network cables out. Serial TX and ground only: the
      board's RX is not connected.
- [ ] Boot mode set to UEFI.

On the capture host:

```bash
python3 tools/hardware/cold_boots.py capture --port /dev/ttyUSB0 --out uefi-boots --off-seconds N
```

`N` is `off_seconds` from the machine record. For each boot, cut the power and
press Enter; the tool counts the off time down; press Enter again and restore
the power. **Do not repeat a failed boot.** It keeps its number and counts.

```bash
python3 tools/hardware/cold_boots.py check uefi-boots --firmware uefi --digests digests.txt
```

It passes only with ten boots out of ten, each printing the kernel digest from
`digests.txt` and reaching the end of the boot. Run it again with `--record`
and the machine's fields to write one evidence record per boot.

Then write the session record, fill in what it lists as empty, and check it:

```bash
python3 tools/hardware/records.py session uefi-boots --machine machine.json --firmware uefi --digests digests.txt
```

```bash
python3 tools/hardware/records.py check uefi-boots/session.json --machine machine.json --qualify
```

Commit the folder as `evidence/lab/ref-x86_64-01/r2/uefi-boots/`, beside
`machine/`. CI checks every record there again.

- [ ] The session qualifies. If it does not, commit it as it is: a failed
      series is a result.

- [ ] Session folder read for private data, then committed there, failures
      included. **That folder is the evidence for the issue and for gate G1.**
- [ ] The records that `--record` wrote, for the test matrix only, committed
      under `evidence/physical/uefi-boot/` with the logs they name. They are
      made from the same logs and prove nothing that the session does not.
- [ ] Each difference from the QEMU boot filed as its own issue.
- [ ] If any boot failed: the count goes in a comment on #28, which stays open.

## 7. Ten cold boots, legacy BIOS (KOS-112)

- [ ] Boot mode set to Legacy, recorded as a new firmware setting.
- [ ] The **same stick, not rewritten**: one image carries both loaders.

As in section 6, with `--out bios-boots` and `--firmware legacy-bios`, and the
same `digests.txt`. This is what shows that both paths ran the same kernel.

## 8. Verifier with the build machine disconnected (KOS-317)

This needs the native verifier and its reference result lines (#59), and
section 6 finished. **Neither exists yet.** The record and its checks do.

- [ ] An image from `main` that runs the eight pilot-a1 inputs, written and
      read back as in section 5.
- [ ] `reference.txt`: the eight result lines that the hosted run and the QEMU
      run both gave for the same inputs, one per line, from the linked run.
      Copy it into the folder of the logs.
- [ ] **Disconnect.** Build machine: no cable to the board or to the capture
      host, and off or in another room. Board: Ethernet and BMC network out,
      no keyboard, RX open. Capture host: its own network off.
- [ ] A photo of the bench as it is during the run, without serial numbers or
      anything private, or a statement if there is no photo.

Capture at least three cold boots, as in section 6:

```bash
python3 tools/hardware/cold_boots.py capture --port /dev/ttyUSB0 --out verifier-boots --boots 3 --off-seconds N
```

```bash
python3 tools/hardware/records.py session verifier-boots --machine machine.json --firmware uefi --digests digests.txt --boots 3 --reference verifier-boots/reference.txt
```

The tool counts the matching lines and takes the time from power-on to the
first verdict. For each boot, add peak RAM, peak stack and the time of each of
the eight verifications under `measurements`, each with the whole line of the
log that says it. `check --qualify` then requires eight of eight in every boot,
in order, with the codes of the upstream manifest.

- [ ] Any mismatch is reported on #60 and #59. The expected values are never
      changed to match.

## 9. If the board has no legacy boot

1. Record what the setup screen offers and the firmware revision, with a photo.
2. Set "Legacy (CSM) boot available" to "no" in `reference-x86_64.md`.
3. Leave the T1 BIOS cells of the test matrix `pending`. SeaBIOS under QEMU
   does not fill them.
4. Ask the maintainer to choose: a second board, `ref-x86_64-bios-01`, used
   only for KOS-112; or a support policy in which legacy BIOS is tested in an
   emulator only, and every citation of the gate says so.

## 10. Recovery

- [ ] Before the first run: the vendor's BIOS recovery procedure is printed,
      and the recovery stick is made and labelled.
- [ ] A board that does not start: AC off, check the serial cable, clear CMOS,
      load defaults, set section 4 again. Record all of it as a new revision.
- [ ] A bad stick: write and read back a new one. The disks are never needed to
      recover the board.

## 11. Later runs that reuse this bench

| Issue | Adds | Starts when |
|---|---|---|
| #67, #78 | Drivers for the PCI IDs recorded in section 3 | The IDs are measured and #65 works |
| #60 | Section 8 | #59 (native verifier) and #28 |
| #73 | A fixed number of power cuts during commits, on the dedicated disks only; the number is set before the first cut | #72 and #67 |
| #86 | At least three independently booted nodes, with the map of role, key and input to machine | #85 and #78 |
