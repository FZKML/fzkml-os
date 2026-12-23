# KOS-713: framebuffer terminal, compositor, desktop and FZKML Studio

Issue: [#109](https://github.com/FZKML/fzkml-os/issues/109).
Decision owner: maintainer.

**Decision, 2026-12-23: deferred, all four items.** The maintainer gave it in
a working session, and it is recorded on the issue. The rest of this record was
prepared by an assistant for the day the question comes back.

## What exists

The kernel can write text to the boot framebuffer (KOS-108) and does so only
for its own messages. User space has no display, input or USB service. The
reference board is a headless server board; by the vendor's account, its graphics come from its
management controller; its serial port is the operator's console (ADR 0001).

## Items

Every row needs the ones above it.

| Item | Needs first | Who would use it | Acceptance workload | Effort | Recommendation |
|---|---|---|---|---|---|
| USB host controller and keyboard | device capabilities (#64), PCI service (#65) | anyone at a screen | 10,000 key events, sent by a scripted device in QEMU, arrive once and in order; unplugging and replugging recovers | XL, unsafe review | Defer |
| Framebuffer terminal | the row above, and the serial shell (#103) | an operator without a serial cable | the operator runbook of #103 completed on screen and keyboard alone, with the transcript equal to the serial one | L | Defer. **First to take up**, because it reuses the shell |
| Compositor and window protocol | the row above, shared memory (#50) | none named | two clients draw at 1920×1080 for one hour; one that crashes or hangs neither stops the other nor reads its pixels | XL | Defer |
| Desktop applications | the row above, a general filesystem | none named | none can be written without a user | several XL | Defer |
| FZKML Studio | the row above, native inference (#95) | researchers, who today use a conventional host | one named research task finished natively and compared with the same task on the host | several XL | Defer. A client on another machine that talks to a node may serve the same user sooner (after #87) |

## Why defer

- No gate needs a screen: G2 to G6 are all judged over serial or the network.
- Nobody has been named who needs one, and the issue requires that first.
- A USB stack and a compositor add a large amount of code that reads untrusted
  input, before the project has an independent reviewer.

## When to look again

#103 is closed, **and** a named person needs to operate a node without a
serial cable or a network. Then decide on the terminal and its input only.
