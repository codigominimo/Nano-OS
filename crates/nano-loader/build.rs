fn main() {
    // UEFI usa PE/COFF con la ABI de Windows x64: basta cambiar el subsistema.
    for arg in [
        "/SUBSYSTEM:EFI_APPLICATION",
        "/ENTRY:efi_main",
        "/NODEFAULTLIB",
        "/Brepro",
        "/DEBUG:NONE",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
