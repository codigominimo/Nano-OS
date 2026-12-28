//! Controlador virtio-blk (interfaz moderna), una petición cada vez. Se
//! distribuye por el repositorio y el kernel lo carga si ve su hardware.
#![no_std]
#![no_main]

use nano_driver::disk::{self, Kernel};
use nano_driver::virtio_blk::{self, BlockDisk};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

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
    if !virtio_blk::matches(device.pci()) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Ok(mut block) = BlockDisk::open(&mut kernel, device.pci()) else {
        return FAILED;
    };
    let register =
        |_: &mut Kernel, state, handler| (host.on_interrupt)(host.context, state, handler);
    block.interrupts(&mut kernel, device.pci(), register, host.wait);
    match disk::add(host, block) {
        Some(()) => OK,
        None => FAILED,
    }
}
