//! Call the dispatcher with arbitrary register states. The properties checked
//! are in `fzkml_syscall::fuzz::run`, shared with tests/dispatch.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_syscall::fuzz::run(data);
});
