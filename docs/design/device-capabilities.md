# Device capabilities

Status: proposal for [#64](https://github.com/FZKML/fzkml-os/issues/64)
(KOS-402). **Not started:** #55 is open. ADR 0009 is accepted and fixes the
interface; this note says how the kernel can implement it, and lists what the
ADR leaves open. S04 builds `driver-manager` on it, so S04 should review
"Questions".

## Objects

| Object | Kernel record | Created |
|---|---|---|
| `MmioRegion` | physical range; for each 4 KiB page in use, the address space that maps it | At boot, for `init` |
| `IoPortRange` | port range; which process has which ports enabled | At boot |
| `Irq` | I/O APIC input or MSI vector; the bound notification, its badge and the capability used; `masked` or `unacknowledged` and `again` | At boot |
| `DmaPool` | none | At boot, one |
| `MemoryRegion` with `dma` | as other regions, plus the physical base; always contiguous | `dma_create` |

`fzkml-cap` already has the first three types with their rights and windows,
so revocation reaches them. `DmaPool` (code 11) and call 60 are new.

## Ownership and accounting

- **Boot objects** cost nobody anything, and are never destroyed.
- **An MMIO mapping** charges page tables and a 64-byte record to the address
  space, like shared memory. The device pages themselves are not charged.
- **Exclusivity needs a set of the pages in use, not one entry per page:** a
  gap can be terabytes wide. A search through the mapping records that belong
  to device regions is enough, because there are few of them.
- **Enabled ports** need a bitmap of 8 KiB for each process that uses any. It is
  charged to the process at the first `ioport_enable`.
- **DMA buffers** are charged to the process named in the call. Destroying one
  gives the quota back, although the frames stay in quarantine. Otherwise the
  charge would have no owner. The kernel counts quarantined frames and prints
  the count, so the leak is visible.

## Mapping device registers

- `as_map` accepts an `MmioRegion`: uncached, never executable, never through
  the physmap. `EXECUTE` fails with `InsufficientRights`: no capability to
  device registers can carry it.
- `fzkml-maps` records the mapping, so the existing revocation path unmaps it
  and flushes the TLB before the call returns.
- `usercopy.rs` and the IPC buffer must refuse device pages. The kernel reads
  a buffer more than once or in any width, and a device register can react to
  that. The IPC buffer is already limited to `MemoryRegion`s; **the user copy
  is not, and needs a check and a test.**
- The kernel's own pages (ADR 0009, "What the kernel keeps") are cut out of the
  ranges at boot. A test compares every range `init` receives with that list.

## Ports

- The TSS gets a bitmap behind it. For a process without ports, its offset
  points past the segment limit, so every `in` and `out` faults and a switch
  costs nothing.
- When a thread of a process with ports is about to run, the kernel copies
  that process's bitmap, unless it is already there.
- `ioport_disable`, revocation and process destruction update the bitmap in
  the TSS as well, before they return.

## Interrupts

- **In the handler:** mask the I/O APIC input, or set `unacknowledged` for an
  MSI; signal the notification; end the interrupt. The handler takes only
  `IrqSpinLock`s. **This is the main change to the kernel:** `ntfn_signal`
  runs today under the capability lock, which a handler must not take. The
  proposal is that a handler sets a bit in a pending set, and the kernel
  delivers the signals just before it returns to a thread, when no lock is
  held. This reuses the point where preemption happens.
- **Cost of that choice:** a signal waits until the interrupted kernel code
  releases its locks. The delay has to be measured and stated.
- **Order at `irq_ack` for an I/O APIC input:** a level-triggered line that is
  still active raises the interrupt again at once. That is correct, because the
  device has not been served.
- **Revocation** masks the input or drops the MSI, clears its pending bit, and
  unbinds. After it returns, no signal arrives.

## DMA buffers

`dma_create` takes the pages from the frame allocator: contiguous, at most
4 MiB, below the address limit, zeroed. It checks everything and reserves the
quota before it takes a frame, so that a failure changes nothing.

**Not isolated from the device:** until the IOMMU is in use, ADR 0009's trust
statement applies to every claim. This design does not change that.

## Failure handling

| Event | Result |
|---|---|
| Access outside the window, or after a revocation | Page fault; FAULT report; the other processes continue |
| Second process maps the page, enables the port or binds the `Irq` | `Busy` |
| Driver is killed | Before `proc_kill` returns: registers and buffers unmapped, ports cleared, interrupts masked and unbound |
| `dma_create` without `CONTROL` on the pool | `InsufficientRights` |
| No contiguous frames left | `QuotaExceeded` would be wrong: the caller has quota. See Q1 |
| MSI storm | One short handler run for each message; no report in v0 (ADR 0009) |

## Tests

ADR 0009's "Evidence required" lists the acceptance tests. In addition:

- one case for each row of "Failure handling";
- a system call with a device page as its buffer fails and does not touch the
  device;
- revoke an `Irq` while its interrupt is pending;
- kill the driver while its device interrupts all the time;
- a ring 3 driver for QEMU's `edu` device, which has registers, an MSI and DMA.
  **#64's acceptance test:** it handles an interrupt, and faults outside its
  window. Whether `edu` is in the QEMU build CI uses has to be checked;
- host tests of the pending set against a model.

## Steps

1. MMIO mappings and the check in the user copy.
2. Ports.
3. The pending set, `irq_bind` and `irq_ack` with I/O APIC inputs.
4. The MSI pool.
5. `DmaPool`, `dma_create` and the quarantine.
6. StartInfo entries for `init`, and the test driver.

## Questions

| # | For | Question | Proposed |
|---|---|---|---|
| Q1 | Maintainer | Error when there is quota but no contiguous memory | `NotReady` says "try again later", which may never help. A new code, `OutOfMemory` (25), is clearer |
| Q2 | Maintainer | Does a destroyed DMA buffer give back the quota? | Yes, as above. If not, `driver-manager` pays for the leak until reboot, which bounds it |
| Q3 | S04 | Does a driver need write-combining for its registers? | No in v0: always uncached |
| Q4 | S04 | Does `driver-manager` need to see how often an `Irq` arrived, to detect a storm? | Not in v0 |
| Q5 | Maintainer | Is a signal that waits for the interrupted code's locks acceptable? | Yes, with the measured bound in the evidence |
