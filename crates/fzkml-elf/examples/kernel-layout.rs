//! Check a built kernel against its link layout (KOS-103, ADR 0003 "Kernel
//! image requirements"), on the host, with the same parser the loaders use.
//!
//!     cargo run -p fzkml-elf --example kernel-layout -- KERNEL_ELF...
//!
//! Beyond what `fzkml_elf::parse` already enforces (ET_EXEC x86-64, page
//! alignment, higher half, sorted and non-overlapping segments, no W+X, entry
//! in an executable segment), the layout `kernel/linker.ld` promises must
//! hold: exactly three PT_LOAD segments, text R+X, rodata R and data R+W in
//! that order, the first at the kernel base, and the entry point at the
//! start of text, where `.text._start` is placed. Exits 1 on any mismatch.

use std::process::ExitCode;

use fzkml_elf::{Limits, PF_R, PF_W, PF_X, parse};

const KERNEL_BASE: u64 = 0xFFFF_FFFF_8000_0000;
const EXPECTED: [(&str, u32); 3] = [
    ("text", PF_R | PF_X),
    ("rodata", PF_R),
    ("data", PF_R | PF_W),
];

fn check(bytes: &[u8]) -> Result<Vec<String>, String> {
    let elf = parse(bytes, &Limits::KERNEL).map_err(|e| format!("rejected by fzkml-elf: {e}"))?;
    let segs: Vec<_> = elf.load_segments().collect();
    if segs.len() != EXPECTED.len() {
        return Err(format!(
            "{} PT_LOAD segments, expected 3 (text, rodata, data)",
            segs.len()
        ));
    }
    let mut lines = Vec::new();
    for (seg, (name, flags)) in segs.iter().zip(EXPECTED) {
        let h = &seg.header;
        if h.p_flags & (PF_R | PF_W | PF_X) != flags {
            return Err(format!(
                "{name} segment at {:#x} has flags {:#x}, expected {flags:#x}",
                h.p_vaddr, h.p_flags
            ));
        }
        lines.push(format!(
            "{name:6} vaddr {:#x} memsz {:#x} flags {:#x}",
            h.p_vaddr, h.p_memsz, h.p_flags
        ));
    }
    if segs[0].header.p_vaddr != KERNEL_BASE {
        return Err(format!(
            "text starts at {:#x}, expected {KERNEL_BASE:#x}",
            segs[0].header.p_vaddr
        ));
    }
    if elf.entry() != KERNEL_BASE {
        return Err(format!(
            "entry {:#x} is not the start of text {KERNEL_BASE:#x}",
            elf.entry()
        ));
    }
    lines.push(format!("entry  {:#x}", elf.entry()));
    Ok(lines)
}

fn main() -> ExitCode {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: kernel-layout KERNEL_ELF...");
        return ExitCode::from(2);
    }
    let mut failed = false;
    for p in &paths {
        match std::fs::read(p)
            .map_err(|e| e.to_string())
            .and_then(|b| check(&b))
        {
            Ok(lines) => {
                println!("{p}: layout ok");
                for l in lines {
                    println!("  {l}");
                }
            }
            Err(e) => {
                println!("{p}: {e}");
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
