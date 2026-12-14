//! Fuzz smoke test: the body of the cargo-fuzz target (`fuzz/`) run on the
//! host over seeded mutations of the golden fixtures and of random valid
//! BootInfos. It finds no new inputs; it shows the target's properties hold
//! on a few hundred thousand inputs on every CI run. `FZKML_PROPTEST_CASES`
//! scales it.

mod common;

use common::*;
use fzkml_boot_info::fuzz;

fn mutate(rng: &mut Rng, input: &[u8]) -> Vec<u8> {
    let mut v = input.to_vec();
    for _ in 0..1 + rng.below(4) {
        if v.is_empty() {
            v.push(rng.next() as u8);
            continue;
        }
        let at = rng.below(v.len() as u64) as usize;
        match rng.below(6) {
            0 => v[at] ^= 1 << rng.below(8),
            1 => v[at] = rng.next() as u8,
            2 => {
                // An interesting 32-bit value over a field.
                let x: u32 = [0, 1, 20, 24, 36, 320, 4096, 65536, u32::MAX][rng.below(9) as usize];
                for (i, b) in x.to_le_bytes().into_iter().enumerate() {
                    if let Some(slot) = v.get_mut(at + i) {
                        *slot = b;
                    }
                }
            }
            3 => v.truncate(at),
            4 => v.insert(at, rng.next() as u8),
            _ => {
                v.remove(at);
            }
        }
    }
    v
}

#[test]
fn fuzz_target_holds_on_mutated_fixtures() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let mut seeds: Vec<Vec<u8>> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    let mut rng = Rng(0xF022_5EED);
    for _ in 0..64 {
        seeds.push(random_spec(&mut rng).encode());
    }
    let per_seed = cases(4000);
    for seed in &seeds {
        fuzz::run(seed);
        for _ in 0..per_seed {
            fuzz::run(&mutate(&mut rng, seed));
        }
    }
}

#[test]
fn fuzz_target_holds_on_random_bytes() {
    let mut rng = Rng(0xB17E5);
    for _ in 0..cases(20_000) {
        let n = rng.below(1024) as usize;
        let v: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        fuzz::run(&v);
    }
}
