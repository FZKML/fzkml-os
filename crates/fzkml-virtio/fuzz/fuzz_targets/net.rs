//! The network driver against a card that lies. The properties checked are in
//! `fzkml_virtio::fuzz_net::run`, shared with tests/net.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_virtio::fuzz_net::run(data);
});
