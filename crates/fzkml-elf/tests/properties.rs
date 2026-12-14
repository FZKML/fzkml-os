//! Seeded property tests over random valid images built here (not by the
//! crate). `FZKML_PROPTEST_CASES` scales them.

use fzkml_elf::*;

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

fn cases(default: u64) -> u64 {
    std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// (p_type, flags, offset, vaddr, filesz, memsz, align)
type Ph = (u32, u32, u64, u64, u64, u64, u64);

fn build(entry: u64, phdrs: &[Ph], size: usize) -> Vec<u8> {
    let mut b = vec![0u8; size];
    b[..4].copy_from_slice(b"\x7fELF");
    b[4] = 2;
    b[5] = 1;
    b[6] = 1;
    b[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
    b[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
    b[20..24].copy_from_slice(&1u32.to_le_bytes());
    b[24..32].copy_from_slice(&entry.to_le_bytes());
    b[32..40].copy_from_slice(&64u64.to_le_bytes());
    b[52..54].copy_from_slice(&64u16.to_le_bytes());
    b[54..56].copy_from_slice(&56u16.to_le_bytes());
    b[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
    for (i, p) in phdrs.iter().enumerate() {
        let o = 64 + i * 56;
        b[o..o + 4].copy_from_slice(&p.0.to_le_bytes());
        b[o + 4..o + 8].copy_from_slice(&p.1.to_le_bytes());
        for (j, v) in [p.2, p.3, p.3, p.4, p.5, p.6].into_iter().enumerate() {
            b[o + 8 + j * 8..o + 16 + j * 8].copy_from_slice(&v.to_le_bytes());
        }
    }
    b
}

/// A random image valid under Limits::KERNEL, with its program headers.
fn random_image(rng: &mut Rng) -> (Vec<u8>, Vec<Ph>) {
    let n = 1 + rng.below(8) as usize;
    let mut vaddr = 0xFFFF_FFFF_8000_0000 + rng.below(1024) * 4096;
    let mut offset = 0u64;
    let mut phdrs = Vec::new();
    for i in 0..n {
        let filesz = rng.below(3) * 4096 + rng.below(4096);
        let filesz = if i == 0 {
            filesz.max(64 + 56 * 9)
        } else {
            filesz
        };
        let memsz = filesz + rng.below(4) * 4096 + 1;
        let flags = match rng.below(3) {
            0 => PF_R | PF_X,
            1 => PF_R,
            _ => PF_R | PF_W,
        };
        let flags = if i == 0 { PF_R | PF_X } else { flags };
        phdrs.push((PT_LOAD, flags, offset, vaddr, filesz, memsz, 4096));
        offset += filesz.next_multiple_of(4096);
        vaddr += memsz.next_multiple_of(4096) + rng.below(3) * 4096;
    }
    if rng.below(2) == 0 {
        phdrs.push((0x6474_E551, PF_R | PF_W, 0, 0, 0, 0, 16));
    }
    let size = phdrs.iter().map(|p| p.2 + p.4).max().unwrap() as usize;
    let entry = phdrs[0].3 + rng.below(phdrs[0].5);
    let mut b = build(entry, &phdrs, size);
    for x in b.iter_mut().skip(64 + 56 * phdrs.len()) {
        *x = rng.next() as u8;
    }
    (b, phdrs)
}

#[test]
fn random_valid_images_parse_and_read_back() {
    let mut rng = Rng(0x4B4F_532D_3130_3221);
    for _ in 0..cases(3000) {
        let (b, phdrs) = random_image(&mut rng);
        let elf = parse(&b, &Limits::KERNEL).unwrap_or_else(|e| panic!("{e}: {phdrs:x?}"));
        let loads: Vec<_> = phdrs.iter().filter(|p| p.0 == PT_LOAD).collect();
        let segs: Vec<_> = elf.load_segments().collect();
        assert_eq!(segs.len(), loads.len());
        for (s, p) in segs.iter().zip(loads) {
            assert_eq!(s.header.p_vaddr, p.3);
            assert_eq!(s.data, &b[p.2 as usize..(p.2 + p.4) as usize]);
        }
    }
}

#[test]
fn every_truncation_is_rejected_or_still_valid() {
    let mut rng = Rng(7);
    for _ in 0..cases(300) {
        let (b, _) = random_image(&mut rng);
        for _ in 0..20 {
            let n = rng.below(b.len() as u64) as usize;
            match parse(&b[..n], &Limits::KERNEL) {
                // Only possible if every segment's file bytes still fit.
                Ok(elf) => assert!(
                    elf.load_segments()
                        .all(|s| s.data.len() as u64 == s.header.p_filesz)
                ),
                Err(e) => assert!(
                    matches!(
                        e,
                        ElfError::TooShort | ElfError::BadProgramHeaderTable | ElfError::BadSegment
                    ),
                    "{e} at {n}"
                ),
            }
        }
    }
}

#[test]
fn swapping_load_headers_is_unsorted() {
    let mut rng = Rng(8);
    for _ in 0..cases(1000) {
        let (b, phdrs) = random_image(&mut rng);
        let n = phdrs.iter().filter(|p| p.0 == PT_LOAD).count();
        if n < 2 {
            continue;
        }
        let i = rng.below(n as u64 - 1) as usize;
        let j = i + 1 + rng.below((n - i - 1) as u64) as usize;
        let mut c = b.clone();
        let (a, z) = (64 + i * 56, 64 + j * 56);
        let tmp: Vec<u8> = c[a..a + 56].to_vec();
        c.copy_within(z..z + 56, a);
        c[z..z + 56].copy_from_slice(&tmp);
        assert_eq!(
            parse(&c, &Limits::KERNEL).err(),
            Some(ElfError::SegmentsUnsorted)
        );
    }
}

#[test]
fn adding_write_to_an_executable_segment_is_rejected() {
    let mut rng = Rng(9);
    for _ in 0..cases(1000) {
        let (mut b, _) = random_image(&mut rng);
        // Segment 0 is always R+X.
        b[64 + 4..64 + 8].copy_from_slice(&(PF_R | PF_W | PF_X).to_le_bytes());
        assert_eq!(
            parse(&b, &Limits::KERNEL).err(),
            Some(ElfError::WritableAndExecutable)
        );
    }
}

#[test]
fn entry_outside_executable_segments_is_rejected() {
    let mut rng = Rng(10);
    for _ in 0..cases(1000) {
        let (mut b, phdrs) = random_image(&mut rng);
        let exec_hit = |e: u64| {
            phdrs.iter().any(|p| {
                p.0 == PT_LOAD
                    && p.1 & PF_X != 0
                    && e >= p.3
                    && u128::from(e) < u128::from(p.3) + u128::from(p.5)
            })
        };
        let entry = rng.next();
        if exec_hit(entry) {
            continue;
        }
        b[24..32].copy_from_slice(&entry.to_le_bytes());
        assert_eq!(parse(&b, &Limits::KERNEL).err(), Some(ElfError::BadEntry));
    }
}
