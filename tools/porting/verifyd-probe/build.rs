//! Link the probe with the runtime's linker script (KOS-316).
fn main() {
    let script = format!(
        "{}/crates/fzkml-runtime/user.ld",
        std::env::var("FZKML_OS").expect("FZKML_OS")
    );
    if std::env::var("TARGET").as_deref() == Ok("x86_64-unknown-none") {
        println!("cargo:rustc-link-arg-bins=-T{script}");
        println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
    }
    println!("cargo:rerun-if-changed={script}");
}
