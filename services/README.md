# services

Isolated user-space services. [`init`](init) (KOS-310) starts and supervises the others, by
the manifest `etc/services` in the initramfs, whose format
[`fzkml-supervise`](../crates/fzkml-supervise/src/manifest.rs) describes.

`verifyd` (KOS-315) exists without its verifier: [`fzkml-verifyd`](../crates/fzkml-verifyd/src/lib.rs)
has the protocol, the buffers and the client, tested with a stub. [What it still waits
for](../docs/porting/verifyd.md).

[`vfs`](vfs) (KOS-407) gives other services files to read, each only those it was granted,
through handles that are capabilities. It serves one archive in the format of the initramfs.
[`fzkml-vfs`](../crates/fzkml-vfs/src/lib.rs) has the rules, the messages and the client.
FAT32 for the ESP waits for a block device (KOS-404).

[`model-runtime`](model-runtime) (KOS-605) runs the models of a list for whoever holds a
capability to one, within the limits the list sets.
[`fzkml-models`](../crates/fzkml-models/src/lib.rs) has the rules, the messages and the
client. It follows ADR 0013, which is not accepted, and its only model is a stand-in.

Planned: `stored` (KOS-408), `identity` (KOS-409), `netd` (KOS-504), `cryptod` (KOS-507), federated roles (KOS-509).
