# ADR 0003: Boot protocol and BootInfo v1

Status: accepted (KOS-006, [#7](https://github.com/FZKML/fzkml-os/issues/7)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Required review: the maintainer, plus the owners of Session A (boot and
platform) and Session B (kernel core), since both sides implement this
contract. No independent reviewer has been appointed
([ADR 0001](0001-scope-and-independence.md), U1).

Scope and claims: [ADR 0001](0001-scope-and-independence.md). Kernel and
TCB boundary: [ADR 0002](0002-microkernel-and-tcb.md).

**This ADR is the test oracle for:**

- the BootInfo crate, KOS-101 ([#18](https://github.com/FZKML/fzkml-os/issues/18));
- the UEFI loader, KOS-104 ([#21](https://github.com/FZKML/fzkml-os/issues/21));
- the BIOS loader, KOS-106 ([#23](https://github.com/FZKML/fzkml-os/issues/23));
- kernel BootInfo validation, KOS-107 ([#24](https://github.com/FZKML/fzkml-os/issues/24));
- the cross-path comparison, KOS-110 ([#27](https://github.com/FZKML/fzkml-os/issues/27)).

Where an implementation and this document disagree, the implementation is
wrong, or this document is amended first.

## Question

What exactly does a loader hand the kernel? The answer has to be the same on
both boot paths, it has to be checkable byte by byte, and the kernel has to be
able to reject it safely when it is wrong.

## Decision

**Decision:** both FZKML loaders, UEFI and BIOS, enter the same kernel ELF:

- in the machine state defined in "Machine state at entry";
- with `RDI` holding the virtual address of a **BootInfo v1** structure, laid
  out exactly as in "BootInfo v1 layout";
- with memory owned as in "Memory ownership at handoff".

The kernel validates BootInfo before using any part of it. If any rule under
"Validation and rejection" fails, it reports the error code on the serial
port and halts.

v1 may change by amending this ADR until gate G1 (KOS-113,
[#30](https://github.com/FZKML/fzkml-os/issues/30)) passes. From then on it is
frozen, and any change is a new version.

## Conventions

- **Byte order:** little-endian throughout.
- **Integer types:** `u8` to `u64` are unsigned integers of that width.
- **Physical addresses** have names ending in `_phys`. **Virtual addresses**
  end in `_virt`. Every address field is one or the other, and no field
  changes meaning between boot paths.
- **Offsets** end in `_off`. They are byte offsets from the first byte of
  BootInfo, so BootInfo contains no pointers, and a copy of it is as valid as
  the original.
- **Sizes and lengths** are in bytes, unless the name says otherwise
  (`_count`).
- **Layout.**
  - Every field sits at its natural alignment.
  - All padding is an explicit `reserved` field, which must be zero.
  - The structure has no implicit padding, so it has exactly one valid byte
    representation for a given set of values.
- **In Rust,** KOS-101 implements the types with `#[repr(C)]` and
  `zerocopy`'s `FromBytes`, `IntoBytes`, `KnownLayout` and `Immutable`. It
  uses `zerocopy::byteorder::little_endian` integer types, which have
  alignment 1, so the validator can read BootInfo from a byte slice at any
  address without `unsafe` code. The zerocopy version is pinned through the
  dependency ledger (KOS-009), and it will be the first crate in the `guest`
  class.
- **Page size:** 4 KiB. "Page-aligned" means aligned to 4096 bytes.

## Kernel image requirements

The loader rejects the kernel, with a message on its own console, unless the
ELF file is:

- ELF64, little-endian, `EM_X86_64`, of type **`ET_EXEC`**;
- built with all `PT_LOAD` segments page-aligned in both file offset and
  virtual address, non-overlapping, and within
  `0xFFFF_FFFF_8000_0000`–`0xFFFF_FFFF_FFFF_FFFF` (the top 2 GiB);
- free of any segment that is both writable and executable;
- built with `e_entry` inside an executable segment;
- at most 64 MiB of total memory size (`p_memsz` summed), a limit enforced
  by `fzkml-elf` (KOS-102).

**Static PIE is not accepted in v1.** Today the kernel builds as a static
position-independent executable (`ET_DYN`, linked at 0), because
`x86_64-unknown-none` defaults to PIE. The target's `kernel` code model
needs the image in the top 2 GiB anyway. KOS-103 therefore links the kernel
at a fixed higher-half address, with `-C relocation-model=static`, a linker
script and no dynamic section. The loaders apply no relocations. Relocation
code would run in ring 0 before the kernel could check anything, and it would
be TCB code with no benefit until address-space layout randomisation is
wanted (open question Q1).

## Machine state at entry

On the first instruction of the kernel entry point (`e_entry`):

| State | Value |
|---|---|
| CPU mode | 64-bit long mode on the bootstrap processor (BSP), ring 0 |
| `CR0` | `PE`, `PG` and `WP` set |
| `CR4` | `PAE` set; `LA57` clear (4-level paging) |
| `EFER` | `LME`, `LMA` and `NXE` set |
| `CR3` | `page_table_root_phys` |
| `RFLAGS` | `IF` = 0 (interrupts masked); `DF` = 0; other bits unspecified |
| `IDTR` | Unspecified. The kernel must not take an exception or unmask interrupts before loading its own IDT (KOS-204). An NMI before then is fatal; this risk is accepted |
| `GDTR`, segments | `CS` is a 64-bit ring-0 code segment, and `SS`, `DS` and `ES` are flat data segments, in a GDT inside a `BootStructures` range. The kernel loads its own GDT before reclaiming that range |
| FPU, SSE, AVX | Unspecified. The kernel is built soft-float (`x86_64-unknown-none` disables SSE) and must not rely on them |
| `RDI` | Virtual address of BootInfo: `physmap_virt_base + bootinfo_phys` |
| `RSP` | `physmap_virt_base + stack_phys + stack_size - 8`. `RSP mod 16 = 8`, and the 8 bytes at `RSP` are zero (a null return address) |
| Other general-purpose registers | Unspecified |
| Calling convention | The entry point is `extern "sysv64" fn(boot_info: *const BootInfoV1) -> !`. It must not return |
| Application processors | Not started by the loader. On UEFI the loader does not use the MP services protocol, so they are halted, waiting for INIT-SIPI-SIPI |
| Firmware | UEFI: `ExitBootServices` has succeeded, the watchdog was disabled beforehand, and no runtime service has been called (`SetVirtualAddressMap` included). BIOS: A20 enabled; no BIOS call is made after the switch to protected mode |
| Interrupt controllers | Legacy PIC and APICs in firmware state. The kernel masks or remaps them (KOS-206) |
| Serial port (COM1, `0x3F8`) | May be initialised by the loader. The kernel reprograms it before use |
| Framebuffer | Contents unspecified. It is not mapped; see "Virtual memory at entry" |

## Virtual memory at entry

| Virtual range | Contents at entry | Attributes |
|---|---|---|
| `0x0000_0000_0000_0000`–`0x0000_7FFF_FFFF_FFFF` (lower half) | **Unspecified.** It may still hold the loader's identity mappings. The kernel treats it as garbage and clears PML4 entries 0–255 before any user mode exists | — |
| `0xFFFF_8000_0000_0000` + *p*, the **physmap** | A direct map of physical address *p*, for every range whose kind is in the **RAM set** below, and nothing else | Read/write, no-execute, write-back. Any page size the loader chooses |
| `0xFFFF_FFFF_8000_0000`–`0xFFFF_FFFF_FFFF_FFFF` | The kernel image, at its ELF virtual addresses | Per segment: `R`, `RW` or `RX`, from the ELF flags. W^X holds |
| Everything else | Unmapped; owned by the kernel | — |

**The RAM set** is `Usable`, `KernelImage`, `BootInfo`, `BootStructures`,
`BootStack`, `Initramfs`, `LoaderReclaimable`, `AcpiReclaimable` and
`AcpiNvs`. The physmap never covers `Reserved`, `FirmwareRuntime`, `BadMemory`
or any MMIO, the framebuffer included. Mapping device memory as write-back
would allow speculative accesses to device registers. The kernel maps device
memory itself, with the right memory type (UC or WC), when it needs it.

**The kernel image** is one contiguous physical copy, so for every byte of the
image:

```text
virt - kernel_virt_start == phys - kernel_phys_start
```

`kernel_phys_start` is page-aligned, and 2 MiB-aligned when the loader can
manage it. The loader has zeroed `.bss` (`p_memsz` beyond `p_filesz`).
`physmap_virt_base` is fixed at `0xFFFF_8000_0000_0000` in v1. It is recorded
in BootInfo so that the kernel checks it rather than assumes it.

## BootInfo v1 layout

BootInfo is one contiguous buffer:

- it starts at the page-aligned physical address `bootinfo_phys`;
- it is at most 64 KiB (`total_size` ≤ 65536);
- it is covered by `BootInfo` ranges in the memory map.

It holds a fixed 320-byte header, followed by a variable area containing the
memory map entries and the strings.

### Header (320 bytes)

| Offset | Size | Field | Type | Meaning |
|---|---|---|---|---|
| `0x000` | 8 | `magic` | `[u8; 8]` | ASCII `FZKBINFO` (`46 5A 4B 42 49 4E 46 4F`) |
| `0x008` | 4 | `version` | `u32` | `1` |
| `0x00C` | 4 | `header_size` | `u32` | `320` |
| `0x010` | 4 | `total_size` | `u32` | Header plus variable area, ≤ 65536 |
| `0x014` | 4 | `flags` | `u32` | Bit 0 `INITRAMFS`, bit 1 `FRAMEBUFFER`, bit 2 `SMBIOS`. Other bits zero |
| `0x018` | 4 | `boot_source` | `u32` | `1` = UEFI, `2` = BIOS |
| `0x01C` | 4 | `reserved0` | `u32` | Zero |
| `0x020` | 8 | `bootinfo_phys` | `u64` | Physical address of this structure |
| `0x028` | 8 | `physmap_virt_base` | `u64` | `0xFFFF_8000_0000_0000` |
| `0x030` | 8 | `page_table_root_phys` | `u64` | Value of `CR3` at entry; a page-aligned PML4 in a `BootStructures` range |
| `0x038` | 4 | `memory_map_off` | `u32` | Offset of the first entry; 8-aligned, ≥ `header_size` |
| `0x03C` | 4 | `memory_map_count` | `u32` | Number of entries, 1–1024 |
| `0x040` | 4 | `memory_map_entry_size` | `u32` | `24` |
| `0x044` | 4 | `reserved1` | `u32` | Zero |
| `0x048` | 8 | `kernel_phys_start` | `u64` | Physical address of the loaded image; page-aligned |
| `0x050` | 8 | `kernel_virt_start` | `u64` | Lowest `PT_LOAD` virtual address; page-aligned |
| `0x058` | 8 | `kernel_size` | `u64` | Bytes from `kernel_virt_start` to the end of the last segment, rounded up to a page |
| `0x060` | 8 | `kernel_entry_virt` | `u64` | `e_entry` |
| `0x068` | 8 | `stack_phys` | `u64` | Base of the boot stack; page-aligned |
| `0x070` | 8 | `stack_size` | `u64` | ≥ 65536, a multiple of 4096 |
| `0x078` | 8 | `initramfs_phys` | `u64` | Page-aligned. Zero unless `INITRAMFS` is set |
| `0x080` | 8 | `initramfs_size` | `u64` | Exact byte length. Zero unless `INITRAMFS` is set |
| `0x088` | 8 | `rsdp_phys` | `u64` | Physical address of the ACPI RSDP. Mandatory |
| `0x090` | 36 | `rsdp` | `[u8; 36]` | Copy of the RSDP. The first `rsdp_len` bytes are valid; the rest are zero |
| `0x0B4` | 4 | `rsdp_len` | `u32` | `20` for ACPI 1.0 (revision 0), `36` for ACPI 2.0+ (revision ≥ 2) |
| `0x0B8` | 8 | `smbios_phys` | `u64` | SMBIOS entry point. Zero unless `SMBIOS` is set |
| `0x0C0` | 8 | `devicetree_phys` | `u64` | Reserved for later ISAs (KOS-711, KOS-712). Zero in v1 on x86-64 |
| `0x0C8` | 8 | `fb_phys` | `u64` | Framebuffer base. Zero unless `FRAMEBUFFER` is set |
| `0x0D0` | 8 | `fb_size` | `u64` | ≥ `fb_stride × fb_height` |
| `0x0D8` | 4 | `fb_width` | `u32` | Pixels |
| `0x0DC` | 4 | `fb_height` | `u32` | Pixels |
| `0x0E0` | 4 | `fb_stride` | `u32` | Bytes per scan line, ≥ `fb_width × 4` |
| `0x0E4` | 4 | `fb_format` | `u32` | `1` = 32-bit BGRX (blue in the lowest byte), `2` = 32-bit RGBX. Other formats are reported as no framebuffer |
| `0x0E8` | 4 | `firmware_vendor_off` | `u32` | String: firmware vendor. UEFI: `FirmwareVendor`, converted from UCS-2 to UTF-8. BIOS: empty |
| `0x0EC` | 4 | `firmware_vendor_len` | `u32` | |
| `0x0F0` | 4 | `firmware_revision` | `u32` | UEFI `FirmwareRevision`; 0 on BIOS |
| `0x0F4` | 4 | `uefi_revision` | `u32` | UEFI system-table revision; 0 on BIOS |
| `0x0F8` | 4 | `loader_name_off` | `u32` | String: loader name and version, e.g. `fzkml-loader-uefi 0.1.0`. Mandatory, non-empty |
| `0x0FC` | 4 | `loader_name_len` | `u32` | |
| `0x100` | 4 | `cmdline_off` | `u32` | String: kernel command line, ≤ 4096 bytes. May be empty |
| `0x104` | 4 | `cmdline_len` | `u32` | |
| `0x108` | 4 | `entropy_flags` | `u32` | Bit 0: CPU reports `RDRAND`. Bit 1: CPU reports `RDSEED`. Bit 2: firmware seed present. Other bits zero |
| `0x10C` | 4 | `entropy_seed_len` | `u32` | `0`, or `32` when bit 2 is set |
| `0x110` | 32 | `entropy_seed` | `[u8; 32]` | UEFI only: bytes from `EFI_RNG_PROTOCOL`. Otherwise zero |
| `0x130` | 16 | `reserved2` | `[u8; 16]` | Zero |

A **string** is an (`_off`, `_len`) pair naming UTF-8 bytes in the variable
area, with no terminator. An empty string has both fields zero.

**Entropy fields report availability, not quality.** The loader does not run
`RDRAND` or `RDSEED`; it copies the CPUID bits. How the kernel and the
entropy service (KOS-311) use these sources, and what happens when there are
none, is decided there. The kernel zeroes `entropy_seed` once it has read it.

### Memory map entry (24 bytes)

| Offset | Size | Field | Type | Meaning |
|---|---|---|---|---|
| `0x00` | 8 | `phys_start` | `u64` | Page-aligned |
| `0x08` | 8 | `length` | `u64` | Non-zero, a multiple of 4096 |
| `0x10` | 4 | `kind` | `u32` | See below |
| `0x14` | 4 | `reserved` | `u32` | Zero |

### Variable area

Memory map entries come first, at `memory_map_off`. Strings follow in any
order. Every offset and range lies within `header_size .. total_size`, and no
two of them overlap. Bytes not covered by an entry or a string are zero.

## Memory kinds and ownership at handoff

| Kind | Code | What it is | Owner at entry | The kernel may reuse it |
|---|---|---|---|---|
| `Usable` | 1 | Free RAM | Kernel | Immediately |
| `KernelImage` | 2 | The loaded kernel segments | Kernel | Never while running |
| `BootInfo` | 3 | This structure | Kernel | After copying what it needs |
| `BootStructures` | 4 | Initial page tables and the loader's GDT | Kernel | After loading its own `CR3` and GDT |
| `BootStack` | 5 | The boot stack | Kernel | After switching to its own stack |
| `Initramfs` | 6 | The initial RAM filesystem | Kernel, then `init` | After `init` has unpacked it (KOS-308) |
| `LoaderReclaimable` | 7 | Loader code and data; UEFI boot-services code and data | Kernel | Immediately |
| `AcpiReclaimable` | 8 | ACPI tables | Kernel | After parsing the tables it needs |
| `AcpiNvs` | 9 | ACPI non-volatile storage | Firmware | Never |
| `Reserved` | 10 | Firmware- or hardware-reserved, including memory-mapped I/O the firmware reports | Firmware or hardware | Never |
| `FirmwareRuntime` | 11 | UEFI runtime-services code and data | Firmware | Never. Runtime services are not called (ADR 0002), but SMM or ACPI code may still use this memory |
| `BadMemory` | 12 | Memory the firmware reports as faulty | — | Never |

Any other kind code is invalid in v1.

**Translation rules.** Both loaders apply these, so that the two paths produce
comparable maps (KOS-110):

- UEFI `EfiConventionalMemory` → `Usable`.
- `EfiLoaderCode`, `EfiLoaderData`, `EfiBootServicesCode` and
  `EfiBootServicesData` → `LoaderReclaimable`. The loader's own allocations
  for the kernel, BootInfo, page tables, stack and initramfs are split out
  under their own kinds.
- `EfiRuntimeServicesCode` and `EfiRuntimeServicesData` → `FirmwareRuntime`.
- `EfiACPIReclaimMemory` → `AcpiReclaimable`; `EfiACPIMemoryNVS` → `AcpiNvs`.
- `EfiUnusableMemory` → `BadMemory`.
- Everything else, including MMIO, port space and persistent memory, →
  `Reserved`.
- E820 type 1 → `Usable`; 3 → `AcpiReclaimable`; 4 → `AcpiNvs`; 5 →
  `BadMemory`; all other types → `Reserved`. The BIOS loader's own memory
  becomes `LoaderReclaimable`, and its allocations are split out as above.
- Page rounding: `Usable` and `LoaderReclaimable` ranges shrink inwards to
  page boundaries; every other kind grows outwards. Where a grown range
  overlaps a neighbour, the stricter kind wins, in this order from strictest:
  `BadMemory`, `Reserved`, `AcpiNvs`, `FirmwareRuntime`, `AcpiReclaimable`,
  then the rest.
- The final map is **canonical**: sorted by `phys_start`, with no overlaps,
  and adjacent entries of the same kind merged. Gaps are allowed and mean "not
  RAM, or not reported".

## Validation and rejection

The kernel runs these checks in this order, and reports the **first** one
that fails. The `fzkml-boot-info` validator (KOS-101) implements exactly this
list. Its golden fixtures include one input per code, each expected to
produce exactly that code.

| Code | Name | Fails when |
|---|---|---|
| 1 | `TooShort` | Fewer than 320 bytes are readable at the BootInfo address |
| 2 | `BadMagic` | `magic` is not `FZKBINFO` |
| 3 | `UnsupportedVersion` | `version` is not 1 |
| 4 | `BadHeaderSize` | `header_size` is not 320 |
| 5 | `BadTotalSize` | `total_size` < 320, or > 65536 |
| 6 | `ReservedNotZero` | A reserved field, an undefined bit in `flags` or `entropy_flags`, or `devicetree_phys` is non-zero |
| 7 | `BadBootSource` | `boot_source` is not 1 or 2 |
| 8 | `BadSelfAddress` | `bootinfo_phys` is not page-aligned, or `physmap_virt_base` is not `0xFFFF_8000_0000_0000` |
| 9 | `BadMemoryMapBounds` | `memory_map_entry_size` is not 24; the count is 0 or > 1024; the offset is misaligned, below `header_size`, or the entries run past `total_size` |
| 10 | `BadMemoryRange` | An entry has zero or unaligned length, an unaligned start, or wraps past 2^64 |
| 11 | `UnknownMemoryKind` | An entry's kind is not 1–12 |
| 12 | `MemoryMapUnsorted` | Entries are not in strictly increasing `phys_start` order |
| 13 | `MemoryMapOverlap` | Two entries overlap |
| 14 | `MemoryMapNotCanonical` | Two adjacent entries (end of one equals start of the next) have the same kind |
| 15 | `NoUsableMemory` | No entry is `Usable` |
| 16 | `BadString` | A string's range is outside the variable area, overlaps the memory map or another string, or is not valid UTF-8; `loader_name` is empty; `cmdline` exceeds 4096 bytes |
| 17 | `BadSelfRange` | `bootinfo_phys .. bootinfo_phys + total_size` is not inside `BootInfo` ranges |
| 18 | `BadKernelRange` | The kernel's physical range is unaligned or not inside `KernelImage` ranges; its virtual range is unaligned or not within the top 2 GiB; the entry point is outside it |
| 19 | `BadPageTableRoot` | `page_table_root_phys` is unaligned or not inside a `BootStructures` range |
| 20 | `BadStack` | `stack_phys` or `stack_size` is unaligned, `stack_size` < 65536, or the stack is not inside `BootStack` ranges |
| 21 | `BadInitramfs` | `INITRAMFS` is set and the range is empty, unaligned or not inside `Initramfs` ranges; or the flag is clear and the fields are non-zero |
| 22 | `BadRsdp` | `rsdp_phys` is zero; `rsdp_len` is not 20 or 36, or does not match the revision byte in `rsdp`; the RSDP signature (`RSD PTR `) or checksums are wrong; bytes past `rsdp_len` are non-zero |
| 23 | `BadSmbios` | `SMBIOS` is set and `smbios_phys` is zero, or it is clear and `smbios_phys` is non-zero |
| 24 | `BadFramebuffer` | `FRAMEBUFFER` is set and a dimension is zero, `fb_stride` < `fb_width × 4`, `fb_size` < `fb_stride × fb_height`, `fb_format` is not 1 or 2, or the range overlaps a RAM-set entry; or the flag is clear and any `fb_` field is non-zero |
| 25 | `BadEntropy` | `entropy_seed_len` is not 0 or 32, or does not match bit 2; bytes of `entropy_seed` past `entropy_seed_len` are non-zero |

**Rules the table does not name** (amended in KOS-101). Three layout rules
above need a place in the order, and the validator gives them one:

- A memory map entry's `reserved` field is checked after code 9, once the
  entries are known to be in bounds, and fails with code 6
  `ReservedNotZero`.
- A byte of the variable area that lies in neither the memory map nor a
  string is checked straight after code 16, and fails with code 6
  `ReservedNotZero`.
- A validator given a byte slice rather than a pointer fails with code 5
  `BadTotalSize` when the slice holds fewer than `total_size` bytes. Bytes
  past `total_size` are ignored.

The `fzkml-boot-info` crate implements these, and its fixtures cover them.

**On rejection,** the kernel writes `BOOTINFO-REJECT <code> <name>` to COM1
and halts with interrupts masked. It does not touch memory outside its own
image and stack to report the error. In the QEMU harness's test
configuration, it then writes the failure code to the `isa-debug-exit` port
(ADR 0005), so a rejection is a recorded `fail` outcome, not a timeout.

**A missing initramfs is not a BootInfo error.** With `INITRAMFS` clear,
BootInfo is valid. The kernel then stops with its own diagnostic (KOS-107),
because it has no `init` to start. A missing framebuffer is not an error
either: the kernel continues on serial.

**What validation does not show.** A valid BootInfo is internally consistent.
Validation cannot show that the memory map is true, that the RSDP is genuine,
or that the kernel image is the one that was built. Those depend on the
firmware and the loader, which are in the TCB (ADR 0002), and on signed boot
later (KOS-702).

## The two paths

Both loaders produce BootInfo through the same `fzkml-boot-info` builder, so
they share one encoder as well as one validator.

| Field | UEFI loader (KOS-104) | BIOS loader (KOS-106) | Expected to differ (KOS-110) |
|---|---|---|---|
| `boot_source` | 1 | 2 | Yes |
| Memory map | `GetMemoryMap` after the last allocation, translated | E820, translated | Granularity and firmware ranges, yes. Free memory (`Usable` plus `LoaderReclaimable`) must agree within 8 MiB; see "Comparing the two paths" |
| Kernel fields | From the same ELF | From the same ELF | Virtual fields and `kernel_size`: no. `kernel_phys_start`: may differ |
| `rsdp` | EFI configuration table (ACPI 2.0 GUID first) | Scan of the EBDA and `0xE0000`–`0xFFFFF` | Address, revision and the table addresses in it may differ, because each firmware builds its own RSDP; the OEM ID may not |
| `smbios_phys` | EFI configuration table (SMBIOS 3 GUID first) | Scan of `0xF0000`–`0xFFFFF` | May differ |
| Framebuffer | GOP, if a 32-bit BGRX or RGBX mode is set | Not provided in v1 (`FRAMEBUFFER` clear) | Yes |
| Firmware strings and revisions | From the system table | Empty and 0 | Yes |
| `loader_name` | `fzkml-loader-uefi <version>` | `fzkml-loader-bios <version>` | Yes |
| Entropy | CPUID bits, plus a 32-byte seed if `EFI_RNG_PROTOCOL` exists | CPUID bits only | Yes |
| `cmdline` | From the image (KOS-105) | Same | No |

### Comparing the two paths

*Added in KOS-110, from the first measured dumps. The maintainer approved
these four rules on 2026-12-23: what counts as free memory, the 8 MiB tolerance,
that loader placement may differ, and which RSDP fields may differ.*

The kernel test
`boot-info.dump` prints BootInfo in a canonical text form, and
`tools/ci/bootinfo_diff.py` compares the dumps of the two paths in `os-kernel`.
It sorts every difference into a class the table above expects: boot source,
firmware info, framebuffer presence, map granularity, or loader placement
(where each loader put the kernel, BootInfo, page tables, stack and
initramfs). A difference with no class is a defect and fails the run. So is
memory that one path reports as RAM and the other does not report at all, and
memory that only one path reports as `BadMemory`.

**What must agree is free memory: `Usable` plus `LoaderReclaimable`.** The
kernel may reuse both kinds immediately. `Usable` alone is not comparable: on
UEFI it leaves out the memory boot services were using, which is `Usable` on
BIOS.

**The tolerance is 8 MiB**, applied to the difference in total and, separately
in each direction, to the memory that is the kernel's on one path and the
firmware's on the other. The second bound stops two opposite errors from
cancelling out in the total. Measured on QEMU 8.2.2 Q35 with OVMF 2024.02 and
SeaBIOS 1.16.3:

| Guest memory | Free, UEFI | Free, BIOS | Difference | `Usable` alone, UEFI / BIOS |
|---|---|---|---|---|
| 128 MiB | 120024 KiB | 125872 KiB | 5848 KiB | 74516 / 122424 KiB |
| 256 MiB (CI) | 251096 KiB | 256944 KiB | 5848 KiB | 205588 / 253496 KiB |
| 1 GiB | 1037528 KiB | 1043376 KiB | 5848 KiB | 992020 / 1039928 KiB |
| 4 GiB | 4183256 KiB | 4189104 KiB | 5848 KiB | 4137744 / 4185656 KiB |

The difference is what OVMF keeps for runtime services, ACPI and itself. It
does not grow with the machine's memory, so the tolerance is a size, not a
percentage. These are emulator measurements. A physical board's firmware may
keep a different amount; its tolerance is set from that board's own dumps.

The G1 claim, "identical kernel hash through dual boot" (KOS-113), refers to
the kernel ELF bytes, which both loaders read from the same image. It does
not refer to BootInfo, which differs by design.

## Compatibility policy

- **Until G1 passes,** v1 may change. Each change amends this ADR in the same
  PR that updates `fzkml-boot-info`, its golden fixtures, both loaders and
  the kernel. No version bump is needed, because every producer and consumer
  lives in this repository and changes together.
- **Once G1 (KOS-113) passes, v1 is frozen.** Any change to the layout, a
  meaning, a kind code or a validation rule is **version 2**, with a new ADR
  or an amendment that keeps v1 intact. A kernel may accept several versions.
  A loader produces exactly one.
- No field, bit or kind code is ever reused with a different meaning, in any
  version.
- Reserved fields stay zero in v1. They exist so that the layout has no
  implicit padding, not as a way to extend v1.

## Alternatives considered

| Alternative | Why not |
|---|---|
| **Multiboot2** | Defines a 32-bit protected-mode entry, so the kernel would need its own long-mode trampoline. Its tag list has no ownership rules for loader memory, and the UEFI and BIOS paths would differ in what they provide. |
| **The Limine protocol** or the `bootloader` crate's `BootInfo` | Workable, but they tie the kernel to an external loader's release cycle, and ADR 0001 has this repository own its loaders. The protocol's details, such as the higher-half direct map, are borrowed where they fit. |
| **Linux boot protocol** (`boot_params`) | Large, historical, and full of fields with no meaning here. |
| **Pointers in BootInfo instead of offsets** | A pointer has to say whether it is physical or virtual, and has to be rewritten when the structure moves. With offsets, the structure is position-independent and can be checked from a byte slice alone. |
| **A CRC or hash over BootInfo** | The loader and the kernel are in the same trust domain, so a checksum detects only accidental corruption, which the structural checks already catch in practice. It may be added in v2 if KOS-110 or physical runs show a need. |
| **Static PIE kernel, relocated by the loader** | Adds relocation processing to both loaders, in the TCB, before the kernel can check anything. Deferred with address-space layout randomisation (Q1). |

## Open questions

| # | Question | Recommended default | Decided by | Needed before |
|---|---|---|---|---|
| Q1 | Kernel address-space layout randomisation | Not in v1. If wanted, v2 adds a relocatable (static PIE) kernel and a randomised `kernel_virt_start` | Maintainer, with ADR 0014 (KOS-701) | G6 |
| Q2 | Framebuffer on the BIOS path (VBE) | Not in v1; serial is mandatory on that path (KOS-106) | Session A | G1 |
| Q3 | Where the command line comes from | A fixed file in the image written by `mkimage` (KOS-105); empty by default | Session A, KOS-105 | KOS-105 |
| Q4 | Tolerance for "usable memory agrees" across paths | **Answered in KOS-110:** 8 MiB on `Usable` plus `LoaderReclaimable`, from measured Q35 dumps; see "Comparing the two paths" | Session A, KOS-110 | KOS-110 |
| Q5 | Boot stack guard page | None. The stack sits in the physmap, and the kernel moves to its own guarded stacks in KOS-204 before taking interrupts | Session B | KOS-204 |

## Consequences

- KOS-103 links the kernel as `ET_EXEC` at a fixed address in the top 2 GiB
  with a static relocation model, and implements the entry signature above.
- KOS-101 is the single encoder and validator. The loaders use it to build
  BootInfo, and the kernel uses it to check BootInfo, so a layout bug cannot
  differ between them. The other side of that trade is that a bug in it
  affects both sides at once. The golden fixtures, written by hand against the
  tables above, are the independent check.
- `zerocopy` becomes the first third-party crate linked into the kernel and
  loaders (`guest` class in `compliance/dependencies.md`). Its unsafe code is
  read as part of admitting it (docs/DEPENDENCY-POLICY.md).
- The frozen v1 means that after G1, a mistake in this ADR is fixed by
  version 2, not by an edit.
