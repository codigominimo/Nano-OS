//! Teclado SPI de Apple: solo si ACPI lo declara. **Sin probar.**

use crate::modules::Platform;
use crate::serial::Serial;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use nano_abi::input::Event;
use nano_driver::disk::memory_bar;
use nano_kernel::i2c::Registers;
use nano_kernel::input::Hid;
use nano_kernel::{apple_spi, pci};

static DECLARED: AtomicBool = AtomicBool::new(false);
/// Registros del controlador, o 0.
static BASE: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);
static PERIOD: AtomicU64 = AtomicU64::new(0);

struct Mmio(u64);

impl Registers for Mmio {
    fn read(&mut self, at: u32) -> u32 {
        // SAFETY: página del controlador, mapeada en `start`.
        unsafe { read_volatile((self.0 + u64::from(at)) as *const u32) }
    }

    fn write(&mut self, at: u32, value: u32) {
        // SAFETY: como en `read`.
        unsafe { write_volatile((self.0 + u64::from(at)) as *mut u32, value) }
    }
}

pub fn declare(id: &str) {
    if id == "APP000D" {
        DECLARED.store(true, Ordering::Relaxed);
    }
}

pub fn start(platform: &mut Platform, devices: &[pci::Device]) {
    if !DECLARED.load(Ordering::Relaxed) {
        return;
    }
    // Controladores SPI de Intel en los MacBook de 2016 y 2017.
    let found = devices
        .iter()
        .find(|d| d.vendor == 0x8086 && matches!(d.id, 0x9D29 | 0x9D2A | 0xA129 | 0xA12A));
    let Some(base) = found.and_then(|&d| memory_bar(platform, d, 0)) else {
        let _ = writeln!(Serial, "NANO spi=unsupported controller");
        return;
    };
    if platform.map_mmio(base, 0x1000).is_err() {
        return;
    }
    apple_spi::start(&mut Mmio(base));
    if let Some(&device) = found {
        nano_kernel::device::claimed(device, "apple-spi");
    }
    PERIOD.store(platform.tsc_khz * 10, Ordering::Relaxed);
    BASE.store(base, Ordering::Relaxed);
    let _ = writeln!(Serial, "NANO spi.keyboard=ready");
}

pub fn poll(hid: &mut Hid, event: impl FnMut(Event)) {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: instrucción siempre disponible en x86-64.
    let now = unsafe { core::arch::x86_64::_rdtsc() };
    if base == 0 || now < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(now + PERIOD.load(Ordering::Relaxed), Ordering::Relaxed);
    if let Some(report) = apple_spi::poll(&mut Mmio(base)) {
        hid.keyboard(&report, event);
    }
}
