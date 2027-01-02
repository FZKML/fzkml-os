//! Feed arbitrary bytes to the reader, the planner and the backend. The
//! properties checked are in `fzkml_graph::fuzz::run`, shared with
//! tests/graph.rs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    fzkml_graph::fuzz::run(data);
});
