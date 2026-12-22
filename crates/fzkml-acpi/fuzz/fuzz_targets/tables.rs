//! Feed arbitrary bytes to every table reader as physical memory. The
//! properties checked are in `fzkml_acpi::fuzz::run`, shared with
//! tests/tables.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_acpi::fuzz::run(data);
});
