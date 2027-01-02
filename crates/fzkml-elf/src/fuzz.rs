//! The body of the `parse` fuzz target, shared with the host fuzz-smoke
//! test. Not part of the stable API.

use crate::{ElfError, Limits, PF_W, PF_X, parse};

/// Limits that differ from [`Limits::KERNEL`], so a fuzzer also reaches
/// the paths a lower-half, unaligned profile takes.
pub const USER_LIKE: Limits = Limits {
    max_file_size: 1 << 20,
    max_program_headers: 16,
    max_load_segments: 8,
    max_total_memsz: 1 << 30,
    require_page_aligned: false,
    vaddr_min: 0x1000,
    vaddr_max: 0x0000_7FFF_FFFF_FFFF,
    process: true,
};

/// Parse `data` under each profile; panic if an accepted image breaks a
/// property every accepted image must have.
pub fn run(data: &[u8]) {
    for limits in [Limits::KERNEL, Limits::PROCESS, USER_LIKE] {
        let Ok(elf) = parse(data, &limits) else {
            let e = parse(data, &limits).err();
            assert!(e.is_some_and(|e| ElfError::from_code(e.code()) == Some(e)));
            continue;
        };
        let mut prev_end: u128 = 0;
        let mut count = 0usize;
        let mut total: u128 = 0;
        for (i, s) in elf.load_segments().enumerate() {
            let h = s.header;
            assert_eq!(s.data.len() as u64, h.p_filesz);
            assert!(h.p_filesz <= h.p_memsz && h.p_memsz != 0);
            assert!(!(h.p_flags & PF_W != 0 && h.p_flags & PF_X != 0));
            assert!(h.p_vaddr >= limits.vaddr_min);
            assert!(h.vaddr_end() - 1 <= u128::from(limits.vaddr_max));
            if i > 0 {
                assert!(u128::from(h.p_vaddr) >= prev_end);
            }
            if limits.require_page_aligned {
                assert!(h.p_vaddr % 4096 == 0 && h.p_offset % 4096 == 0);
            }
            prev_end = h.vaddr_end();
            total += u128::from(h.p_memsz);
            count += 1;
        }
        assert!(count >= 1 && count <= usize::from(limits.max_load_segments));
        assert!(total <= u128::from(limits.max_total_memsz));
        assert_eq!(u128::from(elf.total_memsz()), total);
        assert!(elf.load_segments().any(|s| s.executable()
            && elf.entry() >= s.header.p_vaddr
            && u128::from(elf.entry()) < s.header.vaddr_end()));
    }
}
