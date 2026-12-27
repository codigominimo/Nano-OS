//! Enlaza con el guion del SDK: toda aplicación necesita estas líneas.

fn main() {
    if let Ok(script) = std::env::var("DEP_NANO_SDK_SCRIPT") {
        println!("cargo:rustc-link-arg-bins=-T{script}");
        println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
        println!("cargo:rustc-link-arg-bins=--no-pie");
    }
}
