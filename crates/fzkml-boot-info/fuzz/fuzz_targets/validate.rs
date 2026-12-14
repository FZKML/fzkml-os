//! Feed arbitrary bytes to the validator. The properties checked are in
//! `fzkml_boot_info::fuzz::run`, shared with tests/fuzz_smoke.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_boot_info::fuzz::run(data);
});
