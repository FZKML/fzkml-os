//! Feed arbitrary bytes to the parser. The
//! properties checked are in `fzkml_cpio::fuzz::run`, shared with
//! tests/archive.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_cpio::fuzz::run(data);
});
