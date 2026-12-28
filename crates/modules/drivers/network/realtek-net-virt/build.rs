fn main() {
    // Reubicable: el kernel lo coloca donde quiera. PE en x86-64, ELF en el resto.
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let args: &[&str] = if windows {
        &[
            "/SUBSYSTEM:NATIVE",
            "/ENTRY:nano_driver_entry",
            "/NODEFAULTLIB",
            "/DYNAMICBASE",
            "/Brepro",
            "/DEBUG:NONE",
        ]
    } else {
        &[
            "-pie",
            "--no-dynamic-linker",
            "--entry=nano_driver_entry",
            "-zmax-page-size=4096",
            "-zseparate-loadable-segments",
            "--strip-all",
        ]
    };
    for arg in args {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
