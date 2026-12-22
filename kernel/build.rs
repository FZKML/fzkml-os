//! Link the kernel with its linker script (KOS-103). Only the kernel binary
//! gets the script; host builds of the crate never link it.
fn main() {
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
