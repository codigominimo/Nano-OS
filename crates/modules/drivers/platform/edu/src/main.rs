//! El dispositivo `edu` de QEMU: no sirve para nada salvo para comprobar que
//! las interrupciones llegan a un controlador cargado.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use nano_driver::disk::{Kernel, memory_bar};
use nano_driver::virtio::Bus;
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const STATUS: u64 = 0x24;
const RAISE: u64 = 0x60;
const ACKNOWLEDGE: u64 = 0x64;

fn read(base: u64, at: u64) -> u32 {
    // SAFETY: registro mapeado del dispositivo.
    unsafe { read_volatile((base + at) as *const u32) }
}

fn write(base: u64, at: u64, value: u32) {
    // SAFETY: como en `read`.
    unsafe { write_volatile((base + at) as *mut u32, value) }
}

extern "C" fn interrupt(base: u64) -> bool {
    let status = read(base, STATUS);
    write(base, ACKNOWLEDGE, status);
    status != 0
}

extern "C" fn stop(base: u64) {
    write(base, ACKNOWLEDGE, u32::MAX);
}

/// # Safety
/// Los punteros deben ser válidos durante la llamada, como los entrega el kernel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nano_driver_entry(host: *const Host, device: *const PciDevice) -> u32 {
    // SAFETY: garantizado por el llamador.
    let (host, device) = unsafe { (&*host, *device) };
    if host.version != VERSION {
        return FAILED;
    }
    if (device.vendor, device.id) != (0x1234, 0x11E8) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(base) = memory_bar(&mut kernel, device.pci(), 0) else {
        return FAILED;
    };
    if kernel.map_mmio(base, 0x100).is_err() {
        return FAILED;
    }
    (host.on_stop)(host.context, base, stop);
    if !(host.on_interrupt)(host.context, base, interrupt) {
        return FAILED;
    }
    write(base, RAISE, 1);
    OK
}
