//! The fuzz target's body over seeded mutations of the corpus, on the host.
//! `FZKML_PROPTEST_CASES` scales it.

use fzkml_elf::fuzz;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn fuzz_target_holds_on_mutated_corpus() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let seeds: Vec<Vec<u8>> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "elf"))
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    let per_seed: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);
    let mut rng = Rng(0xE1F);
    for seed in &seeds {
        fuzz::run(seed);
        for _ in 0..per_seed {
            let mut v = seed.clone();
            for _ in 0..1 + rng.below(4) {
                if v.is_empty() {
                    break;
                }
                // Bias towards the headers, where the parser looks.
                let span = v.len().min(if rng.below(4) == 0 {
                    usize::MAX
                } else {
                    64 + 56 * 6
                });
                let at = rng.below(span as u64) as usize;
                match rng.below(4) {
                    0 => v[at] ^= 1 << rng.below(8),
                    1 => v[at] = rng.next() as u8,
                    2 => {
                        let x = [0u64, 1, 0x1000, 0xFFFF_FFFF_8000_0000, u64::MAX]
                            [rng.below(5) as usize];
                        for (i, byte) in x.to_le_bytes().into_iter().enumerate() {
                            if let Some(slot) = v.get_mut(at + i) {
                                *slot = byte;
                            }
                        }
                    }
                    _ => v.truncate(at),
                }
            }
            fuzz::run(&v);
        }
    }
}
