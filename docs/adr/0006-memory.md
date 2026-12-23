# ADR 0006: Memory management

Status: accepted (KOS-201, [#32](https://github.com/FZKML/fzkml-os/issues/32)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Required review: maintainer approval. No independent reviewer has been
appointed ([ADR 0001](0001-scope-and-independence.md), U1).

Related records:

- scope and claims: [ADR 0001](0001-scope-and-independence.md);
- the kernel's scope, and DMA as a TCB boundary:
  [ADR 0002](0002-microkernel-and-tcb.md);
- memory kinds, the physmap and the kernel window at entry:
  [ADR 0003](0003-boot-protocol.md);
- evidence: [ADR 0005](0005-testing-and-evidence.md).

**This ADR is the test oracle for:**

- the physical frame allocator, KOS-203 ([#34](https://github.com/FZKML/fzkml-os/issues/34));
- CPU setup (NX, SMEP, SMAP, IST stacks), KOS-204 ([#35](https://github.com/FZKML/fzkml-os/issues/35));
- kernel virtual memory and page tables, KOS-205 ([#36](https://github.com/FZKML/fzkml-os/issues/36));
- the kernel heap, KOS-207 ([#38](https://github.com/FZKML/fzkml-os/issues/38));
- per-CPU areas, KOS-211 ([#42](https://github.com/FZKML/fzkml-os/issues/42));
- user address spaces, KOS-303 ([#46](https://github.com/FZKML/fzkml-os/issues/46)).

Where an implementation and this document disagree, the implementation is
wrong, or this document is amended first.

## Question

Where does each kind of memory live in the kernel's virtual address space?
How are physical frames and small kernel objects allocated, and from which
contexts? Which hardware protections are required, and how are pages handed
to devices for DMA? Which virtual-memory features wait?

## Decision

**Decision:**

1. **One fixed virtual layout**, by PML4 slot, for 4-level paging. It keeps
   ADR 0003's physmap at `0xFFFF_8000_0000_0000` and kernel image at
   `0xFFFF_FFFF_8000_0000`, and gives every other kernel region its own
   slot. See "Virtual layout".
2. **Physical frames come from a buddy allocator** in the `fzkml-memory`
   crate. It is `no_std`, contains no `unsafe` code, and is tested on the
   host. The kernel gives it a list of free physical ranges, and nothing
   else. See "Physical frame allocator".
3. **Kernel objects come from a size-class allocator** (`fzkml-allocator`,
   KOS-207), which takes pages from the frame allocator and maps them into
   the kernel heap range. It has a hard cap, and running out is an error
   that is reported, never undefined behaviour. See "Kernel object
   allocator".
4. **Nothing allocates in interrupt context.** Interrupt and exception
   handlers neither allocate nor free, frames or objects. Debug builds
   assert it. See "No allocation in interrupt context".
5. **W^X everywhere, guard pages under every kernel stack, NX always, SMEP
   and SMAP whenever the CPU has them.** See "Protections".
6. **DMA buffers are pinned, physically contiguous, zeroed, quota-bounded
   frames**, and are not reused until their device has been stopped. See
   "DMA region policy".
7. **No swap, overcommit, copy-on-write or demand paging** until the
   isolation tests (gate G2) pass. See "Deferred".

## Virtual layout

x86-64 with 4-level paging (ADR 0003: `CR4.LA57` clear). Each PML4 slot
covers 512 GiB. The lower half (slots 0–255) belongs to the current user
address space. The upper half (slots 256–511) is the kernel's, and is the
same in every address space.

| PML4 slot | Virtual range | Region | Mapped as | Set up by |
|---|---|---|---|---|
| 0–255 | `0x0000_0000_0000_0000`–`0x0000_7FFF_FFFF_FFFF` | **User range**, per address space. The lowest 64 KiB and the highest page are never mapped (see below) | User pages: `R`, `RW` or `RX`, never `RWX` | KOS-303 |
| 256–383 | `0xFFFF_8000_0000_0000`–`0xFFFF_BFFF_FFFF_FFFF` | **Physmap**: `0xFFFF_8000_0000_0000` + *p* for every RAM-set frame *p* below 64 TiB (ADR 0003) | `RW`, NX, write-back; kernel image frames `R`, NX | Loader, then KOS-205 |
| 384–447 | `0xFFFF_C000_0000_0000`–`0xFFFF_DFFF_FFFF_FFFF` | Unassigned; never mapped | — | — |
| 448 | `0xFFFF_E000_0000_0000`–`0xFFFF_E07F_FFFF_FFFF` | **Kernel heap** (size-class allocator, and page-granular kernel allocations) | `RW`, NX, write-back | KOS-207 |
| 449–455 | — | Unassigned; never mapped | — | — |
| 456 | `0xFFFF_E400_0000_0000`–`0xFFFF_E47F_FFFF_FFFF` | **Kernel stacks**: thread stacks and IST stacks, each with a guard page | `RW`, NX, write-back | KOS-204, KOS-209 |
| 457–463 | — | Unassigned; never mapped | — | — |
| 464 | `0xFFFF_E800_0000_0000`–`0xFFFF_E87F_FFFF_FFFF` | **Per-CPU areas**, one fixed-size block per CPU, found through `GS` base | `RW`, NX, write-back | KOS-211 (one block for the BSP from KOS-204) |
| 465–471 | — | Unassigned; never mapped | — | — |
| 472 | `0xFFFF_EC00_0000_0000`–`0xFFFF_EC7F_FFFF_FFFF` | **Kernel device window**: the kernel's own MMIO (local APIC, I/O APIC, HPET), and firmware tables outside the physmap | `RW`, NX, uncached | KOS-206 on the loader's tables (static tables for the first 2 MiB), carried over by KOS-205 |
| 473–507 | — | Unassigned; never mapped | — | — |
| 508 | `0xFFFF_FE00_0000_0000`–`0xFFFF_FE7F_FFFF_FFFF` | **Framebuffer window** (KOS-108, [PR #129](https://github.com/FZKML/fzkml-os/pull/129)) | `RW`, NX; write-combining once the kernel programs the PAT (KOS-205), uncached until then | KOS-108 on the loader's tables, carried over by KOS-205 |
| 509–510 | — | Unassigned; never mapped | — | — |
| 511 | `0xFFFF_FF80_0000_0000`–`0xFFFF_FFFF_7FFF_FFFF` | Unassigned; never mapped | — | — |
| 511 | `0xFFFF_FFFF_8000_0000`–`0xFFFF_FFFF_FFFF_FFFF` | **Kernel image**, at its ELF addresses (ADR 0003) | Per segment: `R`, `RW` or `RX` | Loader, then KOS-205 |

Rules for the layout:

- **The unassigned slots are guard space.** Nothing maps them, so a stray
  pointer computed from one region faults instead of reaching the next. A
  later region takes an unassigned slot by amending this table.
- **The kernel half is shared, so its top-level entries are fixed at boot.**
  KOS-205 allocates a PDPT for every assigned kernel slot when it builds the
  kernel's tables, before any user address space exists. KOS-303 copies PML4
  entries 256–511 into each new address space. Later mappings inside a slot
  then appear everywhere without touching each address space's PML4.
- **The physmap stops at 64 TiB.** RAM-set frames at or above
  `0x4000_0000_0000` are left out of the kernel's physmap and out of the
  frame allocator, and the kernel logs how much it ignored. ADR 0003 lets the
  loader map them; those mappings disappear when the kernel loads its own
  `CR3`. Machines with more than 64 TiB of RAM are out of scope.
- **The physmap uses large pages only over RAM.** KOS-205 uses a 2 MiB or
  1 GiB page only where the whole page lies in RAM-set ranges, and splits it
  otherwise, so device memory is never mapped write-back through the physmap
  (ADR 0003).
- **User range edges.** User virtual addresses run from `0x0000_0000_0001_0000`
  to `0x0000_7FFF_FFFF_EFFF`. The lowest 64 KiB stay unmapped, so a null
  pointer plus a small offset faults. The highest page stays unmapped, so a
  `SYSRET` can never return to the first non-canonical address, which
  faults in ring 0 on Intel CPUs.
- **Until KOS-205,** only the loader's tables exist: the physmap, the kernel
  image, with PR #129 the framebuffer window in slot 508, and with KOS-206
  the first 2 MiB of the device window in slot 472, built from page tables
  that are static in the kernel image. The heap, stack and per-CPU regions
  exist only once the kernel has its own tables. Code that runs before then
  allocates nothing.
- **KOS-205 builds the kernel's own tables** with `crates/fzkml-paging`, a
  safe 4-level table editor tested on the host against a model. The kernel
  links the loader's PDPTs for slots 472 and 508 into its new PML4 rather
  than copying them, so the device window and framebuffer mappings keep
  working across the switch; it then re-maps the framebuffer write-combining.
  The physmap is built from runs of RAM-set entries with equal flags, using
  the largest page that fits each run. Before loading CR3 the kernel programs
  the PAT as `WB, WC, UC-, UC, WB, WP, UC-, WT`, the Linux layout (PA1 holds
  WC, selected by PWT alone, so no entry needs the PAT bit), runs `wbinvd`,
  then loads CR3.
- **The kernel leaves the boot stack** right after the switch: it allocates
  guarded IST stacks for the double-fault, NMI and machine-check entries, and
  a guarded 64 KiB main stack in slot 456, and continues there.

## Physical frame allocator

KOS-203 implements this in `crates/fzkml-memory`.

**Algorithm: binary buddy.**

- A block of order *k* is 2^*k* contiguous 4 KiB frames, aligned to its own
  size in *physical* address, so an order-9 block is a 2 MiB-aligned 2 MiB
  range and can back a large page.
- Orders 0 to 10, so the largest block is 4 MiB.
- Allocation takes a free block of the smallest order that fits and splits
  it. Freeing merges a block with its buddy whenever the buddy is free, up to
  order 10. Free memory is therefore always in the unique maximal set of
  aligned blocks, whatever happened before, which is what makes "free
  everything, get back the initial state" testable.
- `free` takes the order. Freeing a block that is not fully allocated, is
  misaligned or lies outside managed memory returns an error and changes
  nothing. The kernel treats that error as a kernel bug and panics.
- General allocations take the highest-addressed suitable block. Allocations
  with an address limit (see "DMA region policy") take the lowest. Low memory
  therefore lasts longest for the devices that need it.

**The crate holds no memory of its own and contains no `unsafe` code.** Its
state is a set of bitmaps in a `&mut [u64]` the kernel supplies: one per
order, recording which blocks are free, and one recording which frames were
ever added, so a free of memory the allocator never managed is refused. The
crate says how many words a given span needs: about three bits per frame of
span, under 0.01 % of memory. It never reads or writes the frames it
manages: it hands out physical addresses, and the kernel maps or zeroes
them. The kernel's only unsafe step is turning the bitmap's frames, taken
from the physmap, into that slice.

**Building the region list.** The kernel supplies regions, and the crate
builds the allocator from them:

1. **Only `Usable` at first.** Every other kind is excluded, including the
   reclaimable ones.
2. **Minus the kernel's own reservations:** physical memory below 1 MiB,
   which is kept for the application-processor startup trampoline
   (KOS-211) and so that physical address 0 is never handed out; the frames
   that hold the allocator's own bitmaps; and anything above 64 TiB.
3. **Later, reclaimable kinds join** when their condition in ADR 0003's
   ownership table is met: `LoaderReclaimable` once the loader's GDT and
   page tables are no longer in use; `BootInfo` after it has been copied;
   `BootStructures` after the kernel loads its own `CR3` and GDT;
   `BootStack` after the switch to a kernel stack; `AcpiReclaimable` after
   ACPI parsing; `Initramfs` after `init` has unpacked it (KOS-308). Each is
   added through the same `free` path, so it merges with its neighbours.
4. **Never:** `KernelImage`, `AcpiNvs`, `Reserved`, `FirmwareRuntime` and
   `BadMemory`.

The kernel image, initramfs and loader reservations are excluded because
they are not `Usable` in the map that the kernel validated (ADR 0003, codes
17–21). The allocator does not trust a region list blindly: building
rejects unaligned, overlapping or wrapping regions.

**Statistics:** total managed frames, free frames, and the largest free block.
The kernel prints them at boot, after building, and again after each
reclaim step. The in-kernel test (KOS-203) allocates to exhaustion, frees
everything and checks that the counters are back to their starting values,
on both boot paths.

**Concurrency.** The allocator is one structure behind one spinlock
(KOS-208). A single lock is enough for a single core (G2). Per-CPU frame
caches are deferred to KOS-211, and they will sit in front of the buddy
allocator, not replace it.

## Kernel object allocator

KOS-207 implements this as `fzkml-allocator`.

- **Size classes** from 16 bytes to 2 KiB, roughly a quarter apart: 16, 32,
  48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536 and 2048 bytes. Each
  class has its own slabs. A slab is an order-0 to order-2 block from the
  frame allocator, mapped into the kernel heap range, holding objects of one
  class only.
- **Larger requests** get whole pages, mapped contiguously in the heap range,
  with an unmapped page after each one, so an overrun faults.
- **Hard cap.** The heap maps at most a fixed number of bytes (open question
  M2). At the cap, or when the frame allocator is empty, allocation fails.
- **Running out is reported, not undefined.** The fallible interface returns
  an error. The `GlobalAlloc` implementation returns null, and the kernel's
  allocation-error path panics with the class, the request size and the
  heap statistics. Kernel objects created on behalf of a process (endpoints,
  threads, address spaces) use the fallible interface, and are charged to
  that process's quota (ADR 0002; ADR 0007, KOS-301). Infallible `alloc`
  types such as `Box::new` and `Vec::push` are kept for boot-time and
  kernel-internal structures whose size has a known bound.
- **Freed memory is not reused across classes** while the slab still holds
  live objects. Empty slabs go back to the frame allocator.
- **Debug builds poison freed objects**, and check the poison when they are
  handed out again.

The heap range, not the physmap, holds slabs. Heap pointers and physmap
pointers are then distinguishable by address, so `free` can reject a
pointer that did not come from the heap. The heap's size is bounded by its
mappings rather than by bookkeeping alone. The cost is a page-table update
for each new slab.

## No allocation in interrupt context

**Rule:** code running in a hardware interrupt handler, an exception handler
(including NMI, machine check and double fault), or with interrupts
disabled because it is part of such a handler, neither allocates nor frees,
from the frame allocator or the heap.

- **Why.** Handlers run at arbitrary points, possibly while the interrupted
  code holds the allocator's lock. With this rule, the allocators' locks are
  never taken in a handler, so they can be plain spinlocks without deadlock,
  and an allocation failure never needs to be handled where nothing can
  recover from it.
- **What handlers do instead.** ADR 0002 delivers a device interrupt to its
  driver as a notification. The notification object exists before the
  interrupt is unmasked, so delivering it allocates nothing. The timer
  handler sets a reschedule flag. Anything that needs memory is done later
  in thread context.
- **Page faults.** In v1, a kernel-mode page fault is a bug and panics
  (KOS-204, KOS-210). A user-mode page fault is reported to the faulting
  thread's handler or ends the process (KOS-303). Neither path maps a new
  frame, because demand paging is deferred.
- **Enforcement.** Each CPU keeps an interrupt-nesting depth in its per-CPU
  area. Every allocator entry point asserts, in debug builds, that the depth
  is zero (KOS-207). The in-kernel test suite runs in debug builds (KOS-202),
  so any handler that allocates fails a test run.

## Protections

### W^X

**No virtual page is writable and executable at the same time, in any
address space, at any level of the paging hierarchy.**

- **Kernel image:** text `RX`, rodata `R`, data and bss `RW` NX, from the ELF
  flags (ADR 0003). Text and rodata are never made writable after boot.
- **Every other kernel region is NX:** the physmap, heap, stacks, per-CPU
  areas and the device and framebuffer windows.
- **Physical aliases of kernel code are read-only.** Kernel image frames
  appear in the physmap too. KOS-205 maps them read-only there (they are not
  written after boot), so no writable alias of ring-0 code exists.
- **User pages** are `R`, `RW` or `RX`. A user page is never `RWX`, and v1
  has no call to switch a page between writable and executable. JIT
  compilers are not supported.
- **Accepted alias:** a frame mapped `RX` into a user address space is also
  mapped `RW` in the physmap. The kernel writes such a frame only while
  loading it, before it is mapped executable.
- **Checked by a page-table walk.** KOS-205 provides an in-kernel test that
  walks every present entry of the kernel's tables and of each test address
  space, and fails on any leaf that is both writable and executable, or on
  any kernel-half leaf without NX outside the image's text.
- `CR0.WP` stays set (ADR 0003), so ring 0 cannot write a read-only page.

### Guard pages

- **Every kernel stack has an unmapped guard page directly below it**:
  thread stacks, IST stacks and per-CPU idle stacks. Stacks are carved from
  the kernel stacks slot in fixed-size slots, and only the stack itself is
  mapped in its slot. Everything between two stacks is unmapped.
- **Thread kernel stacks** are 16 KiB by default; **IST stacks** for double
  fault, NMI and machine check are 16 KiB each (KOS-204). The double-fault
  handler runs on its own IST stack, so a stack overflow that hits a guard
  page ends in a diagnostic (KOS-210), not a triple fault.
- **The boot stack has no guard page** (ADR 0003, Q5). The kernel moves to a
  guarded stack before it enables interrupts.
- **Large heap allocations** have an unmapped page after them (see "Kernel
  object allocator"), and the unassigned PML4 slots separate the regions.

### NX, SMEP, SMAP

| Feature | Policy | Where |
|---|---|---|
| NX (`EFER.NXE`) | **Required.** Set by the loader at entry (ADR 0003). A CPU without NX cannot run FZKML | ADR 0003; checked again by KOS-204 |
| SMEP (`CR4.SMEP`) | Enabled when CPUID reports it. Ring 0 never executes a user page | KOS-204 |
| SMAP (`CR4.SMAP`) | Enabled when CPUID reports it. The kernel reaches user memory only through copy-in and copy-out functions that open access (`STAC`/`CLAC`) for the copy alone, and recover from a fault in it | KOS-204, KOS-303 |
| UMIP (`CR4.UMIP`) | Enabled when CPUID reports it, so user code cannot read descriptor-table addresses with `SGDT`, `SIDT` and similar | KOS-204 |

**What is active is recorded, not assumed.** The kernel prints which of SMEP,
SMAP and UMIP it enabled. The serial log, and so the evidence record (ADR
0005), carries that line. A claim that depends on SMEP or SMAP holds only
for runs whose record shows them enabled. On a CPU without them, the claim
says so.

The copy-in and copy-out functions are the only code that dereferences a
user address. They check that the whole range is within the user range
before touching it, whether or not SMAP is present.

## DMA region policy

ADR 0002 fixes the trust consequences: without an IOMMU, a driver that can
program DMA is in the TCB. This section fixes how the memory is managed.

- **Source.** DMA buffers are frames from the buddy allocator: physically
  contiguous blocks, up to 4 MiB each. Nothing is set aside for DMA at boot.
- **Address limits.** A driver asks for a limit when its device needs one
  (for example, 32-bit DMA). The allocator then returns only a block that
  ends at or below the limit, lowest address first. Devices limited to 24-bit
  ISA DMA are not supported. Memory below 1 MiB is never used for DMA.
- **Quota.** Each driver has a DMA quota, in bytes, granted with its DMA
  capability (ADR 0002; details in ADR 0009, KOS-401). Allocation beyond the
  quota fails.
- **Zeroed and pinned.** The kernel zeroes a DMA buffer before mapping it, so
  a driver never sees a previous owner's data. The buffer stays at its
  physical address for as long as the capability to it exists: it is never
  moved, swapped or reclaimed.
- **Mapping.** A DMA buffer is mapped `RW`, NX, write-back into the
  driver's address space. x86-64 keeps DMA coherent with the caches, so no
  uncached mapping is needed. The kernel tells the driver the buffer's
  physical address; without an IOMMU, that is also the device address.
- **No reuse while a device may still write.** When a DMA capability is
  revoked or its driver exits, its frames are not freed straight away. They
  wait in a quarantine list until the device has been stopped: bus mastering
  cleared through the PCI service (KOS-403) or the device reset. A driver that
  cannot be stopped leaves its frames in quarantine for good. The quota
  bounds that loss, and the kernel reports it.
- **Not DMA:** device registers. MMIO is mapped through device-memory
  capabilities, uncached, and never comes from the frame allocator (ADR
  0002).
- **With an IOMMU** (ADR 0009), each buffer is also mapped in the device's
  IOMMU domain, and unmapped before quarantine ends. Until a negative DMA test
  passes on a given machine, the above is bookkeeping, not isolation.

## Deferred

**Rule: complex virtual-memory policy waits until the isolation tests pass.**
Nothing in this list is started before gate G2 (KOS-300,
[#43](https://github.com/FZKML/fzkml-os/issues/43)) has closed with evidence
(ADR 0005). Each needs its own ADR, or an amendment to this one, when it is
taken up.

| Feature | v1 behaviour |
|---|---|
| Swap, paging to disk | None. Memory is RAM |
| Overcommit | None. A mapping is backed by frames when it is created, and creation fails if they are not there |
| Copy-on-write, `fork`-style sharing | None. Processes are created from an image (KOS-303); sharing is explicit shared-memory IPC (ADR 0002) |
| Demand paging, lazy zero-fill | None. User pages are mapped and zeroed eagerly |
| Memory-mapped files, page cache | None in the kernel; a later file service decides |
| Large pages for user memory | None. The kernel uses them in the physmap only |
| NUMA awareness | None. One frame allocator for all memory |
| Memory hotplug, ballooning | None |
| Kernel address-space layout randomisation | None; ADR 0003, Q1 |
| Kernel page-table isolation (KPTI, for Meltdown) | None. The hardware record (KOS-003) states whether the CPU is affected, and an isolation claim on an affected CPU says so |
| 5-level paging (`LA57`) | None; ADR 0003 requires it clear |
| Memory encryption (SME, SEV, TDX) | None |
| IOMMU programming | ADR 0009 (KOS-401) |

## What this ADR does not decide

- Who pays for kernel objects, and quota sizes: ADR 0007 (KOS-301).
- How drivers get MMIO, IRQ and DMA capabilities: ADR 0009 (KOS-401).
- Scheduling policy. ADR 0002 lists it against ADR 0006 in its open
  questions. This ADR leaves ADR 0002's recommended default (fixed priority
  with round robin) unchanged, and the question moves to KOS-209
  ([#40](https://github.com/FZKML/fzkml-os/issues/40)).

## Alternatives considered

| Alternative | Why not |
|---|---|
| **Bitmap or free-list frame allocator, no buddy** | Simpler, but cannot hand out aligned 2 MiB blocks or contiguous DMA buffers without a separate mechanism, and fragments with no way to merge. |
| **Intrusive free lists stored in the free frames** (the classic buddy) | Needs the allocator to write through the physmap, so `fzkml-memory` would need `unsafe` code and could not be tested on the host without simulating physical memory. External bitmaps cost about three bits per frame and keep the crate safe. |
| **seL4-style untyped memory handed to user space** | ADR 0002 already chose kernel allocation with quotas instead. |
| **Slabs addressed through the physmap** (as Linux does) | Saves a page-table update per slab, but heap and physmap pointers become indistinguishable, and the heap's size is bounded only by bookkeeping. Can be revisited if KOS-207's measurements show the mapping cost matters. |
| **A dedicated low-memory DMA zone reserved at boot** | Wastes memory on machines with no 32-bit devices. An address limit on the shared allocator, with general allocations taken from the top, serves the same need. |
| **Allowing allocation in interrupt handlers with IRQ-safe allocator locks** | Makes every allocator lock disable interrupts, and puts out-of-memory handling where nothing can recover. ADR 0002's notification design means handlers do not need memory. |
| **Placing regions with KASLR** | Deferred with ADR 0003, Q1. Fixed slots keep early debugging and the page-table walk test simple. |

## Open questions

| # | Question | Recommended default | Decided by | Needed before |
|---|---|---|---|---|
| M1 | Largest buddy order | 10 (4 MiB). Raise to 18 (1 GiB) only if 1 GiB user pages are wanted | Session B, KOS-203 | KOS-203 |
| M2 | Kernel heap cap | 1/16 of usable memory at boot, at least 16 MiB and at most 1 GiB. Measured against the G2 workload | Session B, KOS-207 | KOS-207 |
| M3 | Per-CPU area size and maximum CPU count | 64 KiB per CPU, at most 256 CPUs in v1 | Session B, KOS-211 | KOS-211 |
| M4 | Thread kernel stack size | 16 KiB, raised only on measured overflow in tests | Session B, KOS-209 | KOS-209 |
| M5 | Page-attribute table (PAT) layout for write-combining | Program the PAT with WC in an unused entry, as Linux does; until then the framebuffer stays uncached. **Done in KOS-205:** PA1 = WC, the Linux layout | Session B, KOS-205 | KOS-205 |
| M6 | Is the quarantine for undrainable DMA frames ever released? | No: the frames stay quarantined until reboot | Maintainer, ADR 0009 | KOS-401 |

## Consequences

- KOS-203 can start before the kernel's own page tables exist: the buddy
  allocator is host-tested, and the kernel's part is building the region list
  and supplying bitmap storage.
- KOS-205 must build the kernel's tables to match the layout table exactly,
  carry the framebuffer window over from the loader's tables, map the kernel
  image's frames read-only in the physmap, and ship the W^X page-table walk
  test.
- KOS-207's allocator depends on KOS-205 for heap mappings, so the kernel has
  no heap until it has its own page tables. Code before that point uses
  static storage only.
- KOS-204 enables SMEP, SMAP and UMIP when present, installs IST stacks with
  guard pages, and logs which protections are active. Evidence records then
  show it.
- The no-allocation rule constrains every later handler, including drivers'
  interrupt delivery (ADR 0009) and the timer (KOS-206). A handler that needs
  memory has to defer the work to a thread.
- The DMA quarantine means a misbehaving driver can leak up to its quota of
  memory until reboot. That is accepted, since the alternative is reusing
  memory a device may still write.
- Until G2 passes, user memory costs what it maps: no sharing by copy-on-write,
  no swap. Any proposal to change that comes with the G2 evidence and an ADR.
