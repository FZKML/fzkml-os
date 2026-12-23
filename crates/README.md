# crates

Shared libraries. Most are `no_std`; each says whether it needs `alloc`.

| Crate | Issue | `no_std` | `alloc` | Unsafe |
|---|---|---|---|---|
| [`fzkml-abi`](fzkml-abi) | KOS-302 | yes | no | no |
| [`fzkml-sync`](fzkml-sync) | KOS-208 | yes | no | yes (allow-listed) |
| [`fzkml-paging`](fzkml-paging) | KOS-205 | yes | no | no |
| [`fzkml-allocator`](fzkml-allocator) | KOS-207 | yes | no | no |

Planned: `fzkml-boot-info` (KOS-101), `fzkml-elf` (KOS-102), `fzkml-acpi` (KOS-206), `fzkml-memory` (KOS-203), `fzkml-runtime` (KOS-309), `fzkml-hal` (KOS-401).

New crates inherit the workspace lints, which forbid `unsafe` unless the crate is on the KOS-008 list.
