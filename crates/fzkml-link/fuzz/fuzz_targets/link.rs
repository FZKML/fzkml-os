//! Feed arbitrary bytes to the receiver, as a node with the right key could send them.
//! The properties checked are in `fzkml_link::fuzz::run`, shared with tests/session.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_link::fuzz::run(data);
});
