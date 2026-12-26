fn main() {
    // PE reubicable: el kernel lo coloca donde quiera.
    for arg in [
        "/SUBSYSTEM:NATIVE",
        "/ENTRY:nano_driver_entry",
        "/NODEFAULTLIB",
        "/DYNAMICBASE",
        "/Brepro",
        "/DEBUG:NONE",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
