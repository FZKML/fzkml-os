# fzkml-runtime

What FZKML services are built on (KOS-309). See `src/lib.rs` for how to write one,
and `tests/services/` for two that do.

A service has no unsafe code. It cannot name its own entry symbol then, so the
runtime owns `_start`, and `user.ld` finds the service's `main` through the static
that `service!` defines. Linking fails unless there is exactly one.
