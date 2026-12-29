//! Usa 2 MiB de datos y 1 MiB de pila: el kernel da la memoria que haya, sin
//! topes fijos por programa.
#![no_std]
#![no_main]

use core::hint::black_box;
use nano_sdk::println;

nano_sdk::entry!(main);

const BLOCK: usize = 16 * 1024;
static mut DATA: [u8; 2 << 20] = [0; 2 << 20];

/// Baja `levels` veces, con [`BLOCK`] de pila en cada una.
#[inline(never)]
fn dive(levels: usize) -> usize {
    let block = black_box([1_u8; BLOCK]);
    let below = if levels == 0 { 0 } else { dive(levels - 1) };
    below + usize::from(black_box(&block)[BLOCK - 1])
}

fn main() -> u64 {
    // SAFETY: un solo hilo y ninguna otra referencia.
    let data = unsafe { core::slice::from_raw_parts_mut((&raw mut DATA).cast::<u8>(), 2 << 20) };
    for byte in black_box(&mut data[..]).iter_mut().step_by(4096) {
        *byte = 1;
    }
    let pages: usize = black_box(&data[..])
        .iter()
        .step_by(4096)
        .map(|&b| usize::from(b))
        .sum();
    println!("data pages={pages} stack levels={}", dive(63));
    0
}
