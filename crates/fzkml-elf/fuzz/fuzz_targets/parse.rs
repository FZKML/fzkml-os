//! Feed arbitrary bytes to the parser under two limit profiles. The
//! properties checked are in `fzkml_elf::fuzz::run`, shared with
//! tests/fuzz_smoke.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_elf::fuzz::run(data);
});
