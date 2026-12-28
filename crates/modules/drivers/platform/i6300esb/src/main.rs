//! Watchdog del Intel 6300ESB (el que emula QEMU): si el kernel deja de
//! alimentarlo unos veinte segundos, el equipo se reinicia.
#![no_std]
#![no_main]

use core::arch::asm;
use core::ptr::write_volatile;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use nano_driver::disk::{Kernel, memory_bar};
use nano_driver::virtio::Bus;
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION, Watchdog};

#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

// Registros de configuración: solo admiten su anchura exacta.
const CONFIG: u8 = 0x60;
const LOCK: u8 = 0x68;
const RELOAD: u64 = 0x0C;
/// Cada etapa, en unidades de unos 0,98 ms; a la segunda se reinicia.
const STAGE: u32 = 10_000;

/// Dirección de configuración PCI del dispositivo (mecanismo 1).
static ADDRESS: AtomicU32 = AtomicU32::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);

fn select(register: u8) {
    let address = ADDRESS.load(Ordering::Relaxed) | u32::from(register);
    // SAFETY: registro de selección de configuración PCI.
    unsafe { asm!("out dx, eax", in("dx") 0xCF8_u16, in("eax") address, options(nostack)) };
}

fn config8(register: u8, value: u8) {
    select(register);
    // SAFETY: registro de datos, con la anchura que pide el dispositivo.
    unsafe { asm!("out dx, al", in("dx") 0xCFC_u16, in("al") value, options(nostack)) };
}

fn config16(register: u8, value: u16) {
    select(register);
    // SAFETY: como en `config8`.
    unsafe { asm!("out dx, ax", in("dx") 0xCFC_u16, in("ax") value, options(nostack)) };
}

/// Abre los registros protegidos para la escritura siguiente.
fn unlock(base: u64) {
    for value in [0x80, 0x86] {
        // SAFETY: registro mapeado del dispositivo.
        unsafe { write_volatile((base + RELOAD) as *mut u16, value) };
    }
}

fn preload(base: u64, at: u64) {
    unlock(base);
    // SAFETY: como en `unlock`.
    unsafe { write_volatile((base + at) as *mut u32, STAGE) };
}

/// La recarga de la cuenta es de 16 bits.
fn reload(base: u64) {
    unlock(base);
    // SAFETY: como en `unlock`.
    unsafe { write_volatile((base + RELOAD) as *mut u16, 1 << 8) };
}

extern "C" fn feed(base: u64, run: bool) {
    if !run {
        if ARMED.swap(false, Ordering::Relaxed) {
            config8(LOCK, 0);
        }
        return;
    }
    reload(base);
    if !ARMED.swap(true, Ordering::Relaxed) {
        config8(LOCK, 0x02);
    }
}

extern "C" fn stop(base: u64) {
    feed(base, false);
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
    if (device.vendor, device.id) != (0x8086, 0x25AB) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(base) = memory_bar(&mut kernel, device.pci(), 0) else {
        return FAILED;
    };
    if kernel.map_mmio(base, 0x10).is_err() {
        return FAILED;
    }
    let address = 0x8000_0000
        | u32::from(device.bus) << 16
        | u32::from(device.device) << 11
        | u32::from(device.function) << 8;
    ADDRESS.store(address, Ordering::Relaxed);
    // Parado, escala de milisegundos, con reinicio y sin interrupción.
    config8(LOCK, 0);
    config16(CONFIG, 0x0003);
    preload(base, 0x00);
    preload(base, 0x04);
    let watchdog = Watchdog { state: base, feed };
    (host.watchdog)(host.context, &watchdog);
    (host.on_stop)(host.context, base, stop);
    OK
}
