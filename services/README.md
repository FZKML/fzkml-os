# services

Isolated user-space services. [`init`](init) (KOS-310) starts and supervises the others, by
the manifest `etc/services` in the initramfs, whose format
[`fzkml-supervise`](../crates/fzkml-supervise/src/manifest.rs) describes.

Planned: `verifyd` (KOS-315), `vfs` (KOS-407), `stored` (KOS-408), `identity` (KOS-409), `netd` (KOS-504), `cryptod` (KOS-507), federated roles (KOS-509), `model-runtime` (KOS-605).
