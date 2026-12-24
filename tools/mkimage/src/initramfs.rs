//! The initramfs `--file` asks for: a cpio archive in the "newc" format, as
//! `fzkml-cpio` reads it (KOS-308).

use fzkml_cpio::{TRAILER, parse};

/// An archive of `files`, sorted by name, so their order on the command line
/// does not matter. Owner, time and inode numbers say nothing about the
/// machine it was made on.
pub(crate) fn build(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut files: Vec<_> = files.iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (i, (name, data)) in files.iter().enumerate() {
        entry(&mut out, i + 1, 0o100_444, name, data)?;
    }
    entry(&mut out, 0, 0, TRAILER, &[])?;
    // What the kernel will say about it.
    parse(&out).map_err(|e| format!("--file: {e}"))?;
    Ok(out)
}

fn entry(
    out: &mut Vec<u8>,
    inode: usize,
    mode: usize,
    name: &str,
    data: &[u8],
) -> Result<(), String> {
    let (size, name_size) = (data.len(), name.len() + 1);
    out.extend(b"070701");
    // Inode, mode, user, group, links, time, size, four device numbers, the
    // size of the name, checksum.
    for field in [inode, mode, 0, 0, 1, 0, size, 0, 0, 0, 0, name_size, 0] {
        let field = u32::try_from(field).map_err(|_| format!("--file: {name}: too large"))?;
        out.extend(format!("{field:08x}").bytes());
    }
    out.extend(name.bytes());
    out.push(0);
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, data: &[u8]) -> (String, Vec<u8>) {
        (name.to_string(), data.to_vec())
    }

    #[test]
    fn reads_back_in_any_order() {
        let (a, b) = (file("init", b"hello"), file("services/echo", b"echo"));
        let archive = build(&[b.clone(), a.clone()]).unwrap();
        assert_eq!(archive, build(&[a, b]).unwrap());
        let files: Vec<_> = parse(&archive)
            .unwrap()
            .files()
            .map(|f| (f.name, f.data))
            .collect();
        let want: [(&str, &[u8]); 2] = [("init", b"hello"), ("services/echo", b"echo")];
        assert_eq!(files, want);
    }

    #[test]
    fn refuses_what_the_kernel_would() {
        for name in ["", "/init", "../init", "TRAILER!!!"] {
            assert!(build(&[file(name, b"x")]).is_err(), "{name}");
        }
        assert!(build(&[file("a", b"1"), file("a", b"2")]).is_err());
    }
}
