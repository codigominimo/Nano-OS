//! Hostil: lee memoria del kernel. Debe morir sin afectar a nadie.
#![no_std]
#![no_main]

use nano_user::{log, program};

program!(main);

fn main(_pid: u64) -> u64 {
    log("reading the kernel");
    // SAFETY: provoca un fallo de página a propósito.
    unsafe { core::arch::asm!("mov rax, [0x100000]", out("rax") _) };
    log("should not get here");
    1
}
