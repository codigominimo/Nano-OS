fn main() {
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
    println!("cargo:rerun-if-changed=build.rs");
}
