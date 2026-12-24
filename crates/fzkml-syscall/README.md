# fzkml-syscall

What happens between a user thread's registers and the kernel's services
(KOS-304): decoding the number, checking the argument registers in ADR 0008's
order, and writing the status and results back. The numbers, codes and
argument counts come from `fzkml-abi`.

There is no unsafe code and no CPU state here, so the same code runs in the
kernel and under the host fuzz target `dispatch`. The kernel implements the
`Kernel` trait and owns the `syscall` entry and the user memory accesses.
