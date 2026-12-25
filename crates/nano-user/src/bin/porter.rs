//! Hostil: intenta apagar la máquina escribiendo en un puerto de E/S.
#![no_std]
#![no_main]

use nano_user::{log, program};

program!(main);

fn main(_pid: u64) -> u64 {
    // SAFETY: en el anillo 3 provoca #GP a propósito.
    unsafe { core::arch::asm!("out 0xf4, al", in("al") 0x10_u8) };
    log("no deberia llegar aqui");
    1
}
