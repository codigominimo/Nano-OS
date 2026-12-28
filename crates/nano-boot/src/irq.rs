//! Interrupciones de dispositivos: MSI al APIC local. El temporizador sigue en
//! el PIC.

use crate::hardware::Ports;
use crate::modules::Platform;
use crate::serial::Serial;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};
use nano_driver::irq::{Handler, Served};
use nano_kernel::pci;

const APIC: u64 = 0xFEE0_0000;
const END: u64 = APIC + 0xB0;
const SPURIOUS: u64 = APIC + 0xF0;
/// El último vector queda para las espurias.
const FIRST: u32 = 50;
const LAST: u32 = 57;

static NEXT: AtomicU32 = AtomicU32::new(FIRST);

fn register_of(at: u64) -> *mut u32 {
    at as *mut u32
}

/// Encamina las interrupciones de `device` hacia `handler`.
pub fn attach(platform: &mut Platform, device: pci::Device, state: u64, handler: Handler) -> bool {
    let vector = NEXT.load(Ordering::Relaxed);
    if vector >= LAST || platform.map_mmio(APIC, 0x1000).is_err() {
        return false;
    }
    // SAFETY: registro del APIC local, recién mapeado.
    let spurious = unsafe { read_volatile(register_of(SPURIOUS)) };
    // SAFETY: activa el APIC sin tocar las líneas del PIC.
    unsafe { write_volatile(register_of(SPURIOUS), spurious & !0xFF | 0x100 | LAST) };
    let write = |ports: &mut Ports, offset, value| {
        ports.write(device.bus, device.device, device.function, offset, value);
    };
    // Al procesador 0, que es el único.
    let enabled = pci::enable_msi(&mut Ports, write, device, APIC as u32, vector as u16);
    if !enabled || !nano_driver::irq::register(vector, state, handler) {
        return false;
    }
    NEXT.store(vector + 1, Ordering::Relaxed);
    true
}

pub fn interrupt(vector: u32) {
    if vector == LAST {
        return;
    }
    if nano_driver::irq::dispatch(vector) == Served::First {
        let _ = writeln!(Serial, "NANO irq=ok source={vector}");
    }
    // SAFETY: el APIC se mapeó antes de dar el primer vector.
    unsafe { write_volatile(register_of(END), 0) };
}
