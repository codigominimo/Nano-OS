//! Cada máquina `virt` de QEMU tiene la RAM en un sitio.

fn main() {
    let origin = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "0x40200000",
        Ok("riscv64") => "0x80200000",
        _ => return,
    };
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/link.ld");
    println!("cargo:rerun-if-changed=link.ld");
    println!("cargo:rustc-link-arg=--defsym=NANO_BASE={origin}");
    println!("cargo:rustc-link-arg=-T{script}");
}
