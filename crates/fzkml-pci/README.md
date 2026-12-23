# fzkml-pci

PCI enumeration for `driver-manager` (KOS-403,
[ADR 0009](../../docs/adr/README.md), proposed). `no_std`, no allocation, no
`unsafe`, no dependencies.

| Part | What it does |
|---|---|
| `enumerate` | Every function behind the first bus, bridges followed. Reads only. Each bus is walked at most once, whatever the bridges say |
| `bars` | Each register range: kind, address and measured size. Decoding is off while it measures, and everything is put back |
| `interrupts` | MSI and MSI-X; `Msix::table` checks that the table lies inside a measured BAR |
| `quiesce`, `allow_bus_master` | Bus mastering off and legacy interrupts off, and bus mastering on for one function |
| `Bar::shares_page` | Whether two devices' registers would share a page mapping |
| `Window` | Where a register is in the memory-mapped window |

What a device answers is untrusted input. A value that makes no sense is an
error for that function.

**This is a library, not the service.** Nothing in the kernel or in user space
calls it yet: that needs KOS-402 (MMIO capabilities) and the MCFG table. It
isolates nothing either. Until an IOMMU is in use, a device with bus mastering
on can reach all of memory, so it and its driver are trusted.

## Tests

`tests/qemu/*.txt` are two recorded Q35 machines, one started by OVMF and one
by SeaBIOS: 10 functions each, with virtio-blk and NVMe behind root ports,
virtio-net and an Intel 82576. Each holds the configuration space as read
through the memory-mapped window, and the device list QEMU itself reports.
The tests require the two to agree on addresses, IDs, classes and BARs.
Record them again with the pinned QEMU:

```bash
python3 -I tools/fixtures/pci_snapshot.py write
```

A recording cannot answer writes, so there the BAR sizes are measured against
a model of the registers. [`tools/qtest`](../../tools/qtest) measures them on
QEMU's live devices instead, and reads their MSI-X tables. It runs in
`os-qemu` and needs no guest.

Not done: running inside FZKML OS, and the comparison with the reference
board's IDs that KOS-403's acceptance test asks for.
