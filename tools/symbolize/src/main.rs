//! fzkml-symbolize: turn the raw backtrace in a kernel serial log into
//! function names (KOS-210).
//!
//! fzkml-symbolize --elf KERNEL.ELF [LOG]
//!
//! Reads the log (a file, or standard input) for the lines the kernel's
//! diagnostics print (`kernel/src/diag.rs`):
//!
//! - `fzkml-diag: build-id <hex> ...`: checked against the ELF's GNU build
//!   ID, found between its `__build_id_start` and `__build_id_end`
//!   symbols. A mismatch is an error: the addresses would name the wrong
//!   functions.
//! - `fzkml-backtrace: #<n> <address>`: printed again with the function
//!   that contains it, as `#<n> <address> <function>+<offset>`. Frame #0
//!   of a fault is the faulting instruction; the others are return
//!   addresses, looked up one byte back so a call at the end of a function
//!   still names that function.
//!
//! Only the ELF's symbol table is used (no DWARF). Exit status: 0 ok, 1
//! error, 2 usage error.

use std::io::Read as _;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (elf_path, log_path) = match args.as_slice() {
        [flag, elf] if flag == "--elf" => (elf.clone(), None),
        [flag, elf, log] if flag == "--elf" => (elf.clone(), Some(log.clone())),
        _ => {
            eprintln!("usage: fzkml-symbolize --elf KERNEL.ELF [LOG]");
            return ExitCode::from(2);
        }
    };
    match run(&elf_path, log_path.as_deref()) {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("fzkml-symbolize: {e}");
            ExitCode::from(1)
        }
    }
}

fn run(elf_path: &str, log_path: Option<&str>) -> Result<String, String> {
    let elf = std::fs::read(elf_path).map_err(|e| format!("{elf_path}: {e}"))?;
    let log = match log_path {
        Some(p) => std::fs::read(p).map_err(|e| format!("{p}: {e}"))?,
        None => {
            let mut v = Vec::new();
            std::io::stdin()
                .read_to_end(&mut v)
                .map_err(|e| format!("stdin: {e}"))?;
            v
        }
    };
    let image = Elf::parse(&elf)?;
    symbolize(&image, &String::from_utf8_lossy(&log))
}

/// A function symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Symbol {
    start: u64,
    size: u64,
    name: String,
}

#[derive(Debug)]
struct Elf {
    /// Function symbols, sorted by address.
    functions: Vec<Symbol>,
    build_id: Option<Vec<u8>>,
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, String> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| format!("ELF truncated at {at:#x}"))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| format!("ELF truncated at {at:#x}"))
}

fn u64_at(b: &[u8], at: usize) -> Result<u64, String> {
    b.get(at..at + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap_or([0; 8])))
        .ok_or_else(|| format!("ELF truncated at {at:#x}"))
}

fn usize_of(v: u64) -> Result<usize, String> {
    usize::try_from(v).map_err(|_| format!("ELF offset {v:#x} too large"))
}

fn cstr(b: &[u8], at: usize) -> Result<&str, String> {
    let rest = b.get(at..).ok_or("string table offset out of range")?;
    let end = rest
        .iter()
        .position(|&c| c == 0)
        .ok_or("unterminated string")?;
    std::str::from_utf8(&rest[..end]).map_err(|_| "symbol name is not UTF-8".to_string())
}

impl Elf {
    /// The symbol table (SHT_SYMTAB and its linked string table) and the
    /// build ID of an ELF64 little-endian file.
    fn parse(b: &[u8]) -> Result<Elf, String> {
        if b.len() < 64 || &b[..4] != b"\x7fELF" || b[4] != 2 || b[5] != 1 {
            return Err("not an ELF64 little-endian file".into());
        }
        let shoff = usize_of(u64_at(b, 0x28)?)?;
        let shentsize = usize::from(u16_at(b, 0x3A)?);
        let shnum = usize::from(u16_at(b, 0x3C)?);
        if shentsize < 64 {
            return Err("bad section header size".into());
        }
        let section = |i: usize| shoff + i * shentsize;
        let mut functions = Vec::new();
        let mut objects = Vec::new();
        for i in 0..shnum {
            let sh = section(i);
            if u32_at(b, sh + 4)? != 2 {
                continue; // not SHT_SYMTAB
            }
            let off = usize_of(u64_at(b, sh + 0x18)?)?;
            let size = usize_of(u64_at(b, sh + 0x20)?)?;
            let link = u32_at(b, sh + 0x28)? as usize;
            let entsize = usize_of(u64_at(b, sh + 0x38)?)?;
            if entsize < 24 || link >= shnum {
                return Err("bad symbol table".into());
            }
            let stroff = usize_of(u64_at(b, section(link) + 0x18)?)?;
            for s in (off..off + size).step_by(entsize) {
                let name = cstr(b, stroff + u32_at(b, s)? as usize)?;
                let info = b.get(s + 4).copied().ok_or("ELF truncated")?;
                let value = u64_at(b, s + 8)?;
                let sym_size = u64_at(b, s + 16)?;
                let symbol = Symbol {
                    start: value,
                    size: sym_size,
                    name: format!("{:#}", rustc_demangle::demangle(name)),
                };
                match info & 0xF {
                    2 => functions.push(symbol), // STT_FUNC
                    _ => objects.push(symbol),
                }
            }
        }
        if functions.is_empty() {
            return Err("no function symbols (is the ELF stripped?)".into());
        }
        functions.sort_by_key(|s| s.start);
        let find = |n: &str| objects.iter().find(|s| s.name == n).map(|s| s.start);
        let build_id = match (find("__build_id_start"), find("__build_id_end")) {
            (Some(start), Some(end)) if end > start => {
                Some(note_descriptor(&read_vaddr(b, start, end - start)?)?)
            }
            _ => None,
        };
        Ok(Elf {
            functions,
            build_id,
        })
    }

    /// The function containing `addr`, and the offset into it.
    fn lookup(&self, addr: u64) -> Option<(&Symbol, u64)> {
        let i = self.functions.partition_point(|s| s.start <= addr);
        let s = self.functions.get(i.checked_sub(1)?)?;
        let off = addr - s.start;
        (s.size == 0 || off < s.size).then_some((s, off))
    }
}

/// `len` bytes at virtual address `vaddr`, through the program headers.
fn read_vaddr(b: &[u8], vaddr: u64, len: u64) -> Result<Vec<u8>, String> {
    let phoff = usize_of(u64_at(b, 0x20)?)?;
    let phentsize = usize::from(u16_at(b, 0x36)?);
    let phnum = usize::from(u16_at(b, 0x38)?);
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if u32_at(b, ph)? != 1 {
            continue; // not PT_LOAD
        }
        let offset = u64_at(b, ph + 8)?;
        let start = u64_at(b, ph + 0x10)?;
        let filesz = u64_at(b, ph + 0x20)?;
        if start <= vaddr && vaddr + len <= start + filesz {
            let at = usize_of(offset + (vaddr - start))?;
            return b
                .get(at..at + usize_of(len)?)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| "segment truncated".to_string());
        }
    }
    Err(format!("{vaddr:#x} is in no loaded segment"))
}

/// The descriptor of a GNU note: header (namesz, descsz, type), "GNU\0",
/// descriptor.
fn note_descriptor(note: &[u8]) -> Result<Vec<u8>, String> {
    if note.len() < 16 || &note[12..16] != b"GNU\0" {
        return Err("build-ID note is not a GNU note".into());
    }
    let descsz = u32_at(note, 4)? as usize;
    note.get(16..16 + descsz)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| "build-ID note truncated".to_string())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The text after `marker` on a line, if the line has it.
fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.find(marker).map(|i| line[i + marker.len()..].trim())
}

fn symbolize(elf: &Elf, log: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut frames = 0;
    let mut first_of_trace = true;
    for line in log.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = after(line, "fzkml-diag: build-id ") {
            let logged = rest.split_whitespace().next().unwrap_or("");
            match &elf.build_id {
                Some(id) if hex(id) == logged => {
                    out.push_str(&format!("build-id {logged}: matches\n"))
                }
                Some(id) => {
                    return Err(format!(
                        "the log is from build {logged}, the ELF is build {}",
                        hex(id)
                    ));
                }
                None => return Err("the ELF has no build ID to check the log against".into()),
            }
            first_of_trace = true;
        }
        let Some(rest) = after(line, "fzkml-backtrace: ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let (Some(n), Some(addr)) = (parts.next(), parts.next()) else {
            return Err(format!("malformed backtrace line: {line}"));
        };
        let addr = u64::from_str_radix(addr.trim_start_matches("0x"), 16)
            .map_err(|_| format!("bad address in: {line}"))?;
        // Frame #0 of a fault is the faulting RIP; every other frame is a
        // return address, which may be just past the end of its caller.
        let fault_rip = n == "#0" && log.contains("fzkml-exception:") && first_of_trace;
        let probe = if fault_rip {
            addr
        } else {
            addr.saturating_sub(1)
        };
        first_of_trace = false;
        let name = match elf.lookup(probe) {
            Some((s, _)) => format!("{}+{:#x}", s.name, addr - s.start),
            None => "??".to_string(),
        };
        out.push_str(&format!("{n} {addr:#018x} {name}\n"));
        frames += 1;
    }
    if frames == 0 {
        return Err("no fzkml-backtrace lines in the log".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf_with(functions: &[(u64, u64, &str)], build_id: Option<&[u8]>) -> Elf {
        Elf {
            functions: functions
                .iter()
                .map(|&(start, size, name)| Symbol {
                    start,
                    size,
                    name: name.to_string(),
                })
                .collect(),
            build_id: build_id.map(<[u8]>::to_vec),
        }
    }

    #[test]
    fn lookup_finds_the_containing_function() {
        let e = elf_with(&[(0x1000, 0x10, "a"), (0x1010, 0x20, "b")], None);
        assert_eq!(
            e.lookup(0x1000).map(|(s, o)| (s.name.as_str(), o)),
            Some(("a", 0))
        );
        assert_eq!(
            e.lookup(0x1015).map(|(s, o)| (s.name.as_str(), o)),
            Some(("b", 5))
        );
        assert!(e.lookup(0x0FFF).is_none());
        assert!(e.lookup(0x1030).is_none());
    }

    #[test]
    fn return_addresses_are_looked_up_one_byte_back() {
        // A call as the last instruction of `a`: its return address is the
        // first byte of `b`, but the frame belongs to `a`.
        let e = elf_with(
            &[(0x1000, 0x10, "a"), (0x1010, 0x20, "b")],
            Some(&[0xAB, 0xCD]),
        );
        let log = "fzkml-diag: build-id abcd source x\r\nfzkml-backtrace: #0 0x1010\n";
        let out = symbolize(&e, log).unwrap();
        assert!(out.contains("build-id abcd: matches"));
        assert!(out.contains("#0 0x0000000000001010 a+0x10"), "{out}");
    }

    #[test]
    fn a_fault_frame_zero_is_exact() {
        let e = elf_with(&[(0x1000, 0x10, "a"), (0x1010, 0x20, "b")], None);
        let log =
            "fzkml-exception: vector 14\nfzkml-backtrace: #0 0x1010\nfzkml-backtrace: #1 0x1005\n";
        let out = symbolize(&e, log).unwrap();
        assert!(out.contains("#0 0x0000000000001010 b+0x0"), "{out}");
        assert!(out.contains("#1 0x0000000000001005 a+0x5"), "{out}");
    }

    #[test]
    fn a_build_id_mismatch_is_an_error() {
        let e = elf_with(&[(0x1000, 0x10, "a")], Some(&[0x01]));
        let err = symbolize(
            &e,
            "fzkml-diag: build-id 02 source x\nfzkml-backtrace: #0 0x1001\n",
        );
        assert!(err.unwrap_err().contains("build 02"));
    }

    #[test]
    fn no_frames_is_an_error() {
        let e = elf_with(&[(0x1000, 0x10, "a")], None);
        assert!(symbolize(&e, "nothing here\n").is_err());
    }

    #[test]
    fn demangles_v0_names() {
        let n = "_RNvNtCsjNLE6JuW2b4_12fzkml_kernel5ktest10diag_inner";
        assert_eq!(
            format!("{:#}", rustc_demangle::demangle(n)),
            "fzkml_kernel::ktest::diag_inner"
        );
    }

    #[test]
    fn rejects_non_elf() {
        assert!(Elf::parse(b"not an elf").is_err());
    }
}
