# KOS-714: accelerators, Wi-Fi, Bluetooth and self-hosting

Issue: [#110](https://github.com/FZKML/fzkml-os/issues/110).
Decision owner: maintainer.

**Decision, 2026-12-23: deferred, every item.** The maintainer gave it in a
working session, and it is recorded on the issue. The rest of this record was
prepared by an assistant for the day the question comes back.

One rule holds whatever is decided: the system boots and runs its base
services without vendor GPU software, and no CUDA or ROCm compatibility is
promised.

## Items

| Item | Needs first | Who would use it | Acceptance workload | Effort | Recommendation |
|---|---|---|---|---|---|
| Accelerator interface, no device | native inference (#95), SIMD backend (#94) | the model runtime | the reference model runs through the interface on the CPU backend, with unchanged output and at most 5% more time | L | Defer until #95 gives a measured CPU time |
| First GPU or NPU | the row above; a board with an IOMMU in use, because the device can write to all memory (ADR 0002) | someone with a workload the CPU is too slow for | that workload's output within the numeric rules of ADR 0013, at a speed-up named beforehand; a hung device is reset without a reboot | several XL, unsafe review | Defer. Choose a device with public documentation or not at all |
| Wi-Fi | network service (#79), node channel (#80) | a node where no cable can go | the round of #87 completes over Wi-Fi with one node leaving and rejoining | several XL | Defer. Most chips need vendor firmware loaded by the host; ADR 0001 U4 recommends shipping none |
| Bluetooth | a USB host controller | none named | none | XL | Defer. Nothing in the backlog uses it, so "do not proceed" is as good an answer |
| Self-hosting: the OS builds itself | a general filesystem, processes that start others, G6 (#105) | the project's own claim of independence | the kernel, built on FZKML OS, has the digest that CI built | several XL, plus a port of LLVM, `rustc` and `cargo` | Defer. ADR 0001 already allows a conventional build host, so no claim depends on it |

## Why defer

- The reference board has wired Ethernet, and no gate needs any of these.
- CPU inference has not been measured, so nobody can say it is too slow.
- Self-hosting is the largest item in the project. Reproducible builds (#100)
  give much of its benefit: anyone can check what a binary was built from.

## When to look again

| Item | When |
|---|---|
| Accelerators | #95 is closed and CPU inference is too slow for a named workload |
| Wi-Fi, Bluetooth | a named user needs it |
| Self-hosting | after G6 (#105) |
