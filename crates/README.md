# crates

Shared libraries. Most are `no_std`; each says whether it needs `alloc`.

| Crate | Issue | `no_std` | `alloc` | Unsafe |
|---|---|---|---|---|
| [`fzkml-boot-info`](fzkml-boot-info) | KOS-101 | yes | no | no |
| [`fzkml-elf`](fzkml-elf) | KOS-102 | yes | no | no |
| [`fzkml-cpio`](fzkml-cpio) | KOS-308 | yes | no | no |
| [`fzkml-memory`](fzkml-memory) | KOS-203 | yes | no | no |
| [`fzkml-abi`](fzkml-abi) | KOS-302 | yes | no | no |
| [`fzkml-sync`](fzkml-sync) | KOS-208 | yes | no | yes (allow-listed) |
| [`fzkml-paging`](fzkml-paging) | KOS-205 | yes | no | no |
| [`fzkml-acpi`](fzkml-acpi) | KOS-206 | yes | no | no |
| [`fzkml-allocator`](fzkml-allocator) | KOS-207 | yes | no | no |
| [`fzkml-sched`](fzkml-sched) | KOS-209 | yes | no | no |
| [`fzkml-syscall`](fzkml-syscall) | KOS-304 | yes | no | no |
| [`fzkml-cap`](fzkml-cap) | KOS-305 | yes | no | no |
| [`fzkml-entropy`](fzkml-entropy) | KOS-311 | yes | no | no |
| [`fzkml-klog`](fzkml-klog) | KOS-309 | yes | no | no |
| [`fzkml-ipc`](fzkml-ipc) | KOS-306 | yes | no | no |
| [`fzkml-maps`](fzkml-maps) | KOS-307 | yes | no | no |
| [`fzkml-runtime`](fzkml-runtime) | KOS-309 | yes | no | yes (allow-listed) |
| [`fzkml-supervise`](fzkml-supervise) | KOS-310 | yes | yes | no |
| [`fzkml-pci`](fzkml-pci) | KOS-403 | yes | no | no |
| [`fzkml-virtio`](fzkml-virtio) | KOS-404, KOS-502 | yes | no | no |
| [`fzkml-custody`](fzkml-custody) | KOS-409 | yes | no | no |
| [`fzkml-update`](fzkml-update) | KOS-703 | yes | no | no |
| [`fzkml-verifyd`](fzkml-verifyd) | KOS-315 | yes | no | no |
| [`fzkml-models`](fzkml-models) | KOS-605 | yes | no | no |
| [`fzkml-vfs`](fzkml-vfs) | KOS-407 | yes | no | no |
| [`fzkml-package`](fzkml-package) | KOS-708 | yes | no | no |
| [`fzkml-link`](fzkml-link) | KOS-505 | yes | no | no |
| [`fzkml-tensor`](fzkml-tensor) | KOS-602 | yes | yes | no |
| [`fzkml-model-format`](fzkml-model-format) | KOS-603 | yes | no | no |
| [`fzkml-graph`](fzkml-graph) | KOS-604 | yes | yes | no |

Planned: `fzkml-hal` (KOS-401).

New crates inherit the workspace lints, which forbid `unsafe` unless the crate is on the KOS-008 list.
