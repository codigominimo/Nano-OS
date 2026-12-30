//! Usa 2 MiB de datos, 1 MiB de pila, una imagen de 300 MiB casi toda sin
//! tocar y 32 MiB pedidos en marcha: el kernel da la memoria que haya, sin
//! topes fijos por programa.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::hint::black_box;
use nano_sdk::println;

nano_sdk::entry!(main);

const BLOCK: usize = 16 * 1024;
static mut DATA: [u8; 2 << 20] = [0; 2 << 20];
static mut SPARSE: [u8; 300 << 20] = [0; 300 << 20];

/// Pide memoria, la usa, la devuelve y vuelve a pedirla.
fn heap() -> usize {
    let mut pages = 0;
    for _ in 0..2 {
        let mut block: Vec<u8> = Vec::new();
        if block.try_reserve_exact(32 << 20).is_err() {
            return 0;
        }
        block.resize(32 << 20, 1);
        pages += black_box(&block[..])
            .iter()
            .step_by(4096)
            .map(|&b| usize::from(b))
            .sum::<usize>();
    }
    pages
}

/// Baja `levels` veces, con [`BLOCK`] de pila en cada una.
#[inline(never)]
fn dive(levels: usize) -> usize {
    let block = black_box([1_u8; BLOCK]);
    let below = if levels == 0 { 0 } else { dive(levels - 1) };
    below + usize::from(black_box(&block)[BLOCK - 1])
}

/// Calcula varios segundos sin pedir nada y luego no acaba nunca: solo Ctrl+C
/// la para.
fn spin() -> ! {
    for i in 0..500_000_000_u64 {
        black_box(i);
    }
    println!("still running");
    loop {
        black_box(0);
    }
}

fn main() -> u64 {
    let mut args = [0; nano_sdk::ARGS_BYTES];
    if nano_sdk::args(&mut args).trim() == "spin" {
        spin();
    }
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
    // SAFETY: como arriba; solo se toca el último byte.
    let last = unsafe {
        let byte = (&raw mut SPARSE).cast::<u8>().add((300 << 20) - 1);
        byte.write_volatile(7);
        byte.read_volatile()
    };
    let too_much = Vec::<u8>::new().try_reserve_exact(1 << 36).is_err();
    println!(
        "image end={last} heap pages={} too much refused={too_much}",
        heap()
    );
    0
}
