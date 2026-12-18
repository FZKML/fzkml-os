//! Link stage 1 and stage 2 as flat binaries with their linker scripts
//! (ADR 0004, "How the assembly is built"), when building for the
//! bare-metal target. Host builds (workspace clippy) only check the code.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    println!("cargo:rerun-if-changed=stage1.ld");
    println!("cargo:rerun-if-changed=stage2.ld");
    println!("cargo:rerun-if-changed=src/stage1.s");
    println!("cargo:rerun-if-changed=src/stage2.s");
    if std::env::var("TARGET").as_deref() == Ok("x86_64-unknown-none") {
        for (bin, script) in [
            ("fzkml-bios-stage1", "stage1.ld"),
            ("fzkml-bios-stage2", "stage2.ld"),
        ] {
            println!("cargo:rustc-link-arg-bin={bin}=-T{dir}/{script}");
            println!("cargo:rustc-link-arg-bin={bin}=--oformat=binary");
        }
    }
}
