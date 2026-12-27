//! Escribe el guion de enlazado de la arquitectura y se lo pasa a la
//! aplicación como `DEP_NANO_SDK_SCRIPT`.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // La base es `nano_abi::USER_BASE` de cada arquitectura.
    let base = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "0x400000000000",
        _ => "0x2000000000",
    };
    // Cada clase de memoria en sus propias páginas.
    let script = format!(
        "ENTRY(_start)
PHDRS {{
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
    note PT_NOTE FLAGS(4);
}}
SECTIONS {{
    . = {base};
    .text : {{ *(.text._start) *(.text .text.*) }} :text
    . = ALIGN(4096);
    .note.nanoos : {{ KEEP(*(.note.nanoos)) }} :rodata :note
    .rodata : {{ *(.rodata .rodata.* .srodata .srodata.*) *(.got .got.*) }} :rodata
    . = ALIGN(4096);
    .data : {{ *(.data .data.* .sdata .sdata.*) }} :data
    .bss : {{ *(.sbss .sbss.* .bss .bss.*) }} :data
    /DISCARD/ : {{ *(.eh_frame .eh_frame_hdr) }}
}}
"
    );
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default()).join("nano.ld");
    if let Err(error) = fs::write(&path, script) {
        panic!("{}: {error}", path.display());
    }
    println!("cargo::metadata=script={}", path.display());
}
