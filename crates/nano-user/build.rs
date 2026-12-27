fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=user.ld");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        // ELF de dirección fija; la base es `nano_abi::USER_BASE`.
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/user.ld");
        println!("cargo:rustc-link-arg-bins=-T{script}");
        println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
        return;
    }
    // PE de base fija, sin biblioteca de C. La base es `nano_abi::USER_BASE`.
    for arg in [
        "/SUBSYSTEM:NATIVE",
        "/ENTRY:_start",
        "/NODEFAULTLIB",
        "/FIXED",
        "/BASE:0x400000000000",
        "/Brepro",
        "/DEBUG:NONE",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
}
