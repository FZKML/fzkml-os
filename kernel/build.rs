//! Link the kernel with its linker script (KOS-103). Only the kernel binary
//! gets the script; host builds of the crate never link it.
//!
//! FZKML_TEST_HELLO, FZKML_TEST_ECHO: paths of the services the `runtime.*`
//! tests run (KOS-309). Unset: empty files, which those tests refuse.
use std::path::Path;

fn embed(var: &str, name: &str) {
    println!("cargo:rerun-if-env-changed={var}");
    let bytes = match std::env::var(var) {
        Ok(p) if !p.is_empty() => {
            println!("cargo:rerun-if-changed={p}");
            std::fs::read(&p).unwrap_or_else(|e| panic!("{var}={p}: {e}"))
        }
        _ => Vec::new(),
    };
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    std::fs::write(Path::new(&out).join(name), bytes)
        .unwrap_or_else(|e| panic!("write {name}: {e}"));
}

fn main() {
    if std::env::var_os("CARGO_FEATURE_QEMU_TEST").is_some() {
        embed("FZKML_TEST_HELLO", "hello.elf");
        embed("FZKML_TEST_ECHO", "echo.elf");
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target == "x86_64-unknown-none" {
        println!("cargo:rustc-link-arg-bin=fzkml-kernel=-T{dir}/linker.ld");
        println!("cargo:rustc-link-arg-bin=fzkml-kernel=-zmax-page-size=4096");
        // KOS-210: a build ID the kernel prints and the symboliser checks.
        println!("cargo:rustc-link-arg-bin=fzkml-kernel=--build-id=sha1");
    }
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-env-changed=FZKML_SOURCE_REV");
}
