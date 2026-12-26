//! Feed arbitrary bytes to the enumeration as configuration space. The
//! properties checked are in `fzkml_pci::fuzz::run`, shared with
//! tests/config.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_pci::fuzz::run(data);
});
