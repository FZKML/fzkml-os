# fzkml-virtio

VirtIO over PCI, for the block driver (KOS-404) and the network driver
(KOS-502). `no_std`, no allocation, no `unsafe`; its only dependency is
`fzkml-pci`.

| Module | What it does |
|---|---|
| `transport` | Finds the device's structures and checks them against the measured BARs, resets it, agrees on features, sets up queues. Modern transport only |
| `queue` | The split queue. What is in flight is kept in the driver's own memory, so nothing read from the rings is believed unchecked |
| `block` | Read, write and flush, one request at a time |
| `net` | Whole Ethernet frames, 16 buffers each way, link state |
| `fuzz`, `fuzz_net` | A model disk and a model card that can lie, for the tests and the fuzz targets |

**Features used,** with `VERSION_1` required for both:

- block, where offered: `SIZE_MAX`, `RO`, `BLK_SIZE`, `FLUSH`, `CONFIG_WCE`;
- network: `MAC` (required) and, where offered, `STATUS`.

Every other feature is refused, among them indirect descriptors, event indexes,
packed queues, `ACCESS_PLATFORM`, and every network offload.

**What it promises**

- A finished `write` is not durable; a later successful `flush` is, as far as
  the device's word goes. `write_cache` says what the device reports. A device
  with a volatile cache and no flush request is refused.
- Every wait is bounded. A device that is removed, too slow or breaks the
  protocol gives `Gone`, and is not used again until it is reset.
- **A device that was given up can be started again.** `Layout::reset`, or
  `fzkml_pci::reset` if the driver is gone, frees the DMA buffer when it
  succeeds, and only then. A failed start also tells the device to reset.
- With an MSI-X vector, the disk interrupts after each request, and
  `Platform::wait` may wait for that. The card takes three: frame received,
  frame sent, link changed. Without one it is polled. A device that
  does not take the vector is refused.
- `read` changes the caller's buffer only on success.
- `net` never drops a frame silently: `send` says `WouldBlock` when all 16
  buffers are in use. Frames may still be lost on the wire or in the device.

**What it does not do**

- It is a library. No FZKML process runs it yet: that needs KOS-402.
- It has no interrupt from the kernel. In the tests, a message lands in
  ordinary memory; delivery to a process needs the kernel's MSI objects
  (KOS-402).
- It isolates nothing. The checks protect the driver from a faulty device, not
  the machine: without an IOMMU, the device can reach all of memory.
- It does not implement the `fzkml-hal` traits, which do not exist yet. The
  methods follow ADR 0009's proposed shape.

Why not the `virtio-drivers` crate: it reaches devices through raw pointers and
its own `unsafe` HAL trait, which would put `unsafe` code in every driver. The
part needed here is small, and the `Platform` trait lets the same code run in a
host test.

## Tests

- `tests/device.rs`: the model device, honest and lying. Host only.
- [`tools/qtest`](../../tools/qtest)`/tests/block.rs`: QEMU's virtio-blk, with
  no guest. The host reads the image file itself to check what was written.
  It covers cache modes, 4 KiB blocks, read-only disks, failed writes and
  flushes, a slow disk, and removal before and during a request. `os-qemu`
  runs it.
- `tests/net.rs` and `tools/qtest/tests/net.rs`: the same for the network
  card. The test holds the other end of QEMU's wire and compares every byte.
- Fuzz targets `block` and `net`: a device that lies at any moment.

Passing these says something about the driver logic against that virtual
device, and nothing about physical hardware or power loss.
