# fzkml-acpi

A bounded, `no_std`, allocation-free reader for the few ACPI tables the
kernel needs before it has drivers (KOS-206):

- the RSDP (ACPI 1.0 and 2.0+), with both checksums;
- the RSDT or XSDT, to find a table by signature;
- the MADT: local APIC address, I/O APICs, interrupt source overrides,
  processor count;
- the HPET table: the timer block's base address.

It has no `unsafe` code and no dependencies. It never dereferences a
physical address itself: the caller passes a [`PhysMemory`] that copies
bytes out of physical memory, so the same code runs in the kernel and in the
host tests. Every table's length is capped and every table's checksum is
checked before a field of it is used.

It does not interpret AML. Anything that needs the DSDT (power management,
PCI interrupt routing) is later work.

Why not the `acpi` crate: version 6.1.1 with default features off brings
six more crates (`bit_field`, `bitflags`, `byteorder`, `log`, `pci_types`,
`spinning_top` and its `lock_api`, `scopeguard`) into the kernel's `guest`
class, each of which would need its `unsafe` code read
(docs/DEPENDENCY-POLICY.md). The four tables above take a few hundred lines
of safe code.
