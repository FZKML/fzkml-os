# crates

Shared libraries. Most are `no_std`; each says whether it needs `alloc`.

Planned: `fzkml-boot-info` (KOS-101), `fzkml-elf` (KOS-102), `fzkml-acpi` (KOS-206), `fzkml-memory` (KOS-203), `fzkml-allocator` (KOS-207), `fzkml-sync` (KOS-208), `fzkml-abi` (KOS-304), `fzkml-runtime` (KOS-309), `fzkml-hal` (KOS-401).

New crates inherit the workspace lints, which forbid `unsafe` unless the crate is on the KOS-008 list.
