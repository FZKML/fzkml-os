//! The block driver against a device that lies. The properties checked are in
//! `fzkml_virtio::fuzz::run`, shared with tests/device.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_virtio::fuzz::run(data);
});
