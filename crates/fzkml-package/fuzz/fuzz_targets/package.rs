//! Feed arbitrary bytes to the reader. The properties checked are in
//! `fzkml_package::fuzz::run`, shared with tests/package.rs.
#![no_main]

use libfuzzer_sys::Corpus;

// Only packages are kept to go on from. Most changes to something that is refused
// already are refused for the same reason.
libfuzzer_sys::fuzz_target!(|data: &[u8]| -> Corpus {
    if fzkml_package::fuzz::run(data) {
        Corpus::Keep
    } else {
        Corpus::Reject
    }
});

// Every other time, change a word and not a byte.
libfuzzer_sys::fuzz_mutator!(|data: &mut [u8], size: usize, max_size: usize, seed: u32| {
    match fzkml_package::fuzz::change(&data[..size], seed >> 1) {
        Some(new) if seed % 2 == 0 && new.len() <= max_size => {
            data[..new.len()].copy_from_slice(&new);
            new.len()
        }
        _ => libfuzzer_sys::fuzzer_mutate(data, size, max_size),
    }
});
