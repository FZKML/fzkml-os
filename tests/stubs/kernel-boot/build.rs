//! Embed the kernel ELF and command line this stub boots (KOS-103).
//!
//! FZKML_STUB_KERNEL: path to the kernel ELF. Unset: an empty kernel, which
//! the stub rejects at run time (host builds and lints need no kernel).
//! FZKML_STUB_CMDLINE: the kernel command line. Unset: empty.
use std::path::Path;

fn main() {
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    println!("cargo:rerun-if-env-changed=FZKML_STUB_KERNEL");
    println!("cargo:rerun-if-env-changed=FZKML_STUB_CMDLINE");
    let kernel = match std::env::var("FZKML_STUB_KERNEL") {
        Ok(p) if !p.is_empty() => {
            println!("cargo:rerun-if-changed={p}");
            std::fs::read(&p).unwrap_or_else(|e| panic!("FZKML_STUB_KERNEL={p}: {e}"))
        }
        _ => Vec::new(),
    };
    std::fs::write(Path::new(&out).join("kernel.elf"), kernel).expect("write kernel.elf");
    let cmdline = std::env::var("FZKML_STUB_CMDLINE").unwrap_or_default();
    std::fs::write(Path::new(&out).join("cmdline.txt"), cmdline).expect("write cmdline.txt");
}
