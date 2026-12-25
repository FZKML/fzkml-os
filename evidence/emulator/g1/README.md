# Gate G1: identical kernel hash through dual boot (KOS-113)

**Status: evidence prepared, gate not signed.** The gate needs a second
person's reproduction and the maintainer's signature, both below, on
[#30](https://github.com/FZKML/fzkml-os/issues/30).

These are emulator results: QEMU 8.2.2, machine `q35`, with the OVMF and
SeaBIOS builds pinned in `tools/qemu/pins.json`. They show nothing about
physical hardware (ADR 0005).

## What was recorded

One disk image, holding one kernel and both loaders, was booted under OVMF
and SeaBIOS. The digests are in [`digests.txt`](digests.txt); the source
revision is its first line.

| G1 claim | Where it shows |
|---|---|
| One kernel SHA-256 on both paths | The `kernel-sha256` line each loader prints, and the `kernel` artifact of both suite records |
| Memory ownership handed off | `ktest.boot-info.map-sorted` and `ktest.boot-info.reservations-in-map` pass |
| Frame allocator initialised | The `frames:` and `frames total=` lines; `ktest.frames.exhaustion` passes |
| Timer initialised | The `clock:` and `fzkml-timer:` lines; `ktest.clock.calibrated` and `ktest.timer.tick-rate` pass |
| Diagnostics after handoff | `g1-*-diagnostics`: a page fault three calls deep prints the registers and a backtrace |
| The two BootInfos differ only as ADR 0003 expects | [`bootinfo/report.txt`](bootinfo/report.txt): every difference has a class, and free memory agrees within the tolerance (KOS-110) |
| Incompatible BootInfo rejected | `g1-reject-magic`, `g1-reject-version`, `g1-reject-overlap` |

The two loaders always write a valid BootInfo, so the rejection runs enter the
same kernel through a UEFI test stub that damages one field. There is no BIOS
equivalent; the check is in the kernel and does not depend on the loader.

## Reproduce it

You need Ubuntu 24.04 (x86-64) with `git`, a C compiler, `python3` and
`rustup`. Use a fresh clone. Its path does not matter, nor does where cargo
and rustup are installed.

```bash
git clone https://github.com/FZKML/fzkml-os
```

```bash
cd fzkml-os && git checkout --detach 7abffc7c655089c39215db20e7afbeebf614d540
```

```bash
rustup toolchain install && tools/ci/install-qemu.sh
```

```bash
tools/ci/g1.sh --expect-kernel 6153c25f6d4a3bf8761e71add4ea605c05f6d1d5601fe0668d230d4c0896fb93
```

`install-qemu.sh` uses `sudo apt-get`. If Ubuntu has withdrawn a pinned
package version, it fails; do not work around that with `--allow-unpinned`,
because the pin has to be updated first (ADR 0005).

**Expected result:** exit code 0, and these lines:

```text
ok: the kernel has the expected digest 6153c25f6d4a3bf8761e71add4ea605c05f6d1d5601fe0668d230d4c0896fb93
ok: both runs booted one disk image (1907b3bec54ce0bdc56dd7e8ecb78357ed4c3d946279fd350656488eac180e36)
G1 emulator runs: ok, kernel 6153c25f6d4a3bf8761e71add4ea605c05f6d1d5601fe0668d230d4c0896fb93
```

`target/g1/digests.txt` must equal `digests.txt` here.

**Expected serial lines** in `target/g1/g1-ovmf-suite/serial.log` and
`target/g1/g1-seabios-suite/serial.log`:

```text
kernel-sha256 6153c25f6d4a3bf8761e71add4ea605c05f6d1d5601fe0668d230d4c0896fb93
FZKML kernel 0.0.0 (source 7abffc7c6550)
bootinfo: v1 from uefi        (from bios under SeaBIOS)
cpu: nx on wp on smep off smap off umip off
fzkml-test: ktest.frames.exhaustion pass
fzkml-test: ktest.timer.tick-rate pass
ktest: 18 passed, 0 failed
```

SMEP, SMAP and UMIP are off because QEMU's default CPU model has none of
them. `tools/ci/os-kernel.sh` runs the suite with all three on.

Addresses, memory totals, clock frequencies and durations vary from run to
run, so the serial logs' own digests are not expected to match.

## Physical results

| Path | Result |
|---|---|
| UEFI cold boot on the reference board (KOS-111, [#28](https://github.com/FZKML/fzkml-os/issues/28)) | **None.** The board (Supermicro X11SCL-IF) arrived on 2026-12-23; nothing has been measured or booted on it yet (KOS-003, [#4](https://github.com/FZKML/fzkml-os/issues/4)) |
| Legacy BIOS boot (KOS-112, [#29](https://github.com/FZKML/fzkml-os/issues/29)) | **None.** Same reason; whether the board can boot this way is not confirmed either |

## BootInfo v1

ADR 0003 freezes BootInfo v1 when this gate passes. It is not frozen yet.

## Sign-off

To be filled in by people, not by an assistant.

| Role | Name | Date | Kernel digest obtained | Result |
|---|---|---|---|---|
| Second person, reproduction | | | | |
| Maintainer, gate signature | | | | |
