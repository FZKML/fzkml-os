//! Embed what this stub boots (KOS-103, KOS-107).
//!
//! FZKML_STUB_KERNEL: path to the kernel ELF. Unset: an empty kernel, which
//! the stub rejects at run time (host builds and lints need no kernel).
//! FZKML_STUB_CMDLINE: the kernel command line. Unset: empty.
//! FZKML_STUB_INITRD: path to an initramfs. Unset: none, and the
//! `INITRAMFS` flag stays clear.
//! FZKML_STUB_CORRUPT: a fault to inject into the encoded BootInfo, for the
//! kernel's rejection tests: `magic`, `version` or `overlap`. Unset: none.
use std::path::Path;

fn embed_file(var: &str, out: &Path, name: &str) {
    println!("cargo:rerun-if-env-changed={var}");
    let bytes = match std::env::var(var) {
        Ok(p) if !p.is_empty() => {
            println!("cargo:rerun-if-changed={p}");
            std::fs::read(&p).unwrap_or_else(|e| panic!("{var}={p}: {e}"))
        }
        _ => Vec::new(),
    };
    std::fs::write(out.join(name), bytes).unwrap_or_else(|e| panic!("write {name}: {e}"));
}

fn embed_text(var: &str, out: &Path, name: &str, allowed: Option<&[&str]>) {
    println!("cargo:rerun-if-env-changed={var}");
    let text = std::env::var(var).unwrap_or_default();
    if let Some(allowed) = allowed {
        assert!(
            text.is_empty() || allowed.contains(&text.as_str()),
            "{var}={text}: expected one of {allowed:?}"
        );
    }
    std::fs::write(out.join(name), text).unwrap_or_else(|e| panic!("write {name}: {e}"));
}

fn main() {
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let out = Path::new(&out);
    embed_file("FZKML_STUB_KERNEL", out, "kernel.elf");
    embed_file("FZKML_STUB_INITRD", out, "initrd.img");
    embed_text("FZKML_STUB_CMDLINE", out, "cmdline.txt", None);
    embed_text(
        "FZKML_STUB_CORRUPT",
        out,
        "corrupt.txt",
        Some(&["magic", "version", "overlap"]),
    );
}
