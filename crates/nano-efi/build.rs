//! Se enlaza como ELF reubicable; `xtask` lo convierte en PE.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    for arg in [
        "-pie",
        "--no-dynamic-linker",
        "--entry=efi_main",
        "-zmax-page-size=4096",
        "-zseparate-loadable-segments",
        "--strip-all",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
