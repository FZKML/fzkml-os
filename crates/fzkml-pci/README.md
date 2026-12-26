# fzkml-pci

PCI enumeration for `driver-manager` (KOS-403,
[ADR 0009](../../docs/adr/0009-drivers-and-hal.md)). `no_std`, no allocation, no
`unsafe`, no dependencies.

| Part | What it does |
|---|---|
| `enumerate` | Every function behind the first bus, bridges followed. Reads only. Each bus is walked at most once, whatever the bridges say |
| `bars` | Each register range: kind, address and measured size. Decoding is off while it measures, and everything is put back |
| `interrupts` | MSI and MSI-X; `Msix::table` checks that the table lies inside a measured BAR |
| `Msix::entry`, `Msix::enable` | One table entry for the kernel's message, and MSI-X on or off for the function |
| `quiesce`, `allow_bus_master` | Bus mastering off and legacy interrupts off, and bus mastering on for one function |
| `reset` | ADR 0009's "stop the device": bus mastering off, wait for pending transactions, function-level reset, addresses put back. Every wait has a limit. Only success means that the function's DMA memory is free of it |
| `Bar::shares_page` | Whether two devices' registers would share a page mapping |
| `Window` | Where a register is in the memory-mapped window |
| `PortConfig` | The same configuration space through ports `0xCF8` and `0xCFC`, for a machine without an MCFG table. First 256 bytes only |

What a device answers is untrusted input. A value that makes no sense is an
error for that function. A function that vanishes at any point is `Gone`, never
a range or a success: absent functions read as all ones, which can look like
both.

**Limits.** Function-level reset is the PCI Express one. A conventional
function, such as one built into the chipset, gives `NoReset`, and by ADR 0009
its driver is then not restarted. MSI (not MSI-X) is found but not programmed.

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
`os-qemu` and needs no guest. There it also resets the VirtIO disk, the NVMe
drive and the Intel 82576, switches MSI-X, and compares the ports with the
window for every register of every function.

`tests/hostile.rs` is about devices made to be wrong: every size a register can
have, a device that vanishes at each single access, every capability loop, and
a bus on which all 65,536 functions are bridges.

Not done: running inside FZKML OS, and the comparison with the reference
board's IDs that KOS-403's acceptance test asks for.
