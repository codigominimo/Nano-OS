//! Tarjetas Realtek como controlador cargable, para las máquinas que no lo
//! llevan en el kernel (ARM64 y RISC-V).
#![no_std]
#![no_main]

use nano_driver::disk::Kernel;
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION, nic, realtek};

include!("../../../../../nano-driver/runtime.rs");

/// # Safety
/// Los punteros deben ser válidos durante la llamada, como los entrega el kernel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nano_driver_entry(host: *const Host, device: *const PciDevice) -> u32 {
    // SAFETY: garantizado por el llamador.
    let (host, device) = unsafe { (&*host, *device) };
    if host.version != VERSION {
        return FAILED;
    }
    if !realtek::HARDWARE.contains(&(device.vendor, device.id)) {
        return NOT_MINE;
    }
    let added = realtek::open(&mut Kernel(host), device.pci())
        .ok()
        .and_then(|mut card| {
            card.interrupts(|state, handler| (host.on_interrupt)(host.context, state, handler));
            nic::add(host, card)
        });
    match added {
        Some(()) => OK,
        None => FAILED,
    }
}
