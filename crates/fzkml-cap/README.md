# fzkml-cap

ADR 0007's capability model as a data structure (KOS-305): per-process tables,
rights, badges and windows, the derivation tree, quotas, and which objects
live. It decides; the kernel supplies what an object is (the type parameter)
and is told which objects are destroyed.

No unsafe code. Deleting, revoking and tearing down neither allocate nor
recurse, so they cannot fail half-way or overflow a kernel stack.
