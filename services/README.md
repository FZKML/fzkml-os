# services

Isolated user-space services. [`init`](init) (KOS-310) starts and supervises the others, by
the manifest `etc/services` in the initramfs, whose format
[`fzkml-supervise`](../crates/fzkml-supervise/src/manifest.rs) describes.

`verifyd` (KOS-315) exists without its verifier: [`fzkml-verifyd`](../crates/fzkml-verifyd/src/lib.rs)
has the protocol, the buffers and the client, tested with a stub. The service itself waits for the
portable verifier of [FZKML/fzkml#409](https://github.com/FZKML/fzkml/pull/409).

Planned: `vfs` (KOS-407), `stored` (KOS-408), `identity` (KOS-409), `netd` (KOS-504), `cryptod` (KOS-507), federated roles (KOS-509), `model-runtime` (KOS-605).
