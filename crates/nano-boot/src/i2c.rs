//! Teclados y punteros HID sobre I2C, y la identificación de los demás chips
//! conocidos. Los controladores salen de PCI (Intel LPSS) y de ACPI.

use crate::modules::Platform;
use crate::serial::Serial;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use nano_abi::input::Event;
use nano_driver::disk::memory_bar;
use nano_kernel::aml::Id;
use nano_kernel::i2c::{self, Device, Registers, Report};
use nano_kernel::input::Hid;
use nano_kernel::pci;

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

struct Chip {
    address: u16,
    id: Id,
    hid: bool,
}

struct Active {
    bus: u64,
    device: Device,
    hid: Hid,
}

#[derive(Default)]
struct State {
    chips: Vec<Chip>,
    /// Bases que da ACPI.
    bases: Vec<u64>,
    active: Vec<Active>,
    /// Teclas mantenidas del teclado SPI, que se sondea con estos.
    spi: Hid,
    next: u64,
    period: u64,
}

struct Exclusive(UnsafeCell<Option<State>>);
// SAFETY: un solo núcleo y sin interrupciones que entren aquí.
unsafe impl Sync for Exclusive {}
static STATE: Exclusive = Exclusive(UnsafeCell::new(None));

fn state() -> &'static mut State {
    // SAFETY: ver `Exclusive`; ninguna referencia sobrevive a la función que la pide.
    unsafe { (*STATE.0.get()).get_or_insert_with(State::default) }
}

/// Anota un chip que declara ACPI.
pub fn declare(address: u16, id: Id, hid: bool) {
    state().chips.push(Chip { address, id, hid });
}

/// Anota un controlador con la base que declara ACPI.
pub fn controller(base: u32) {
    if base != 0 {
        state().bases.push(u64::from(base));
    }
}

/// Controladores I2C de Intel en modo PCI (Cherry Trail, Skylake y posteriores)
/// se anuncian como «otro bus serie».
fn pci_bases(platform: &mut Platform, devices: &[pci::Device]) -> Vec<(Option<pci::Device>, u64)> {
    let found = devices
        .iter()
        .filter(|d| d.vendor == 0x8086 && (d.class, d.subclass) == (0x0C, 0x80));
    found
        .filter_map(|&d| Some((Some(d), memory_bar(platform, d, 0)?)))
        .collect()
}

pub fn start(platform: &mut Platform, devices: &[pci::Device]) {
    let state = state();
    if state.chips.is_empty() {
        return;
    }
    let mut bases = pci_bases(platform, devices);
    bases.extend(state.bases.drain(..).map(|base| (None, base)));
    let mut ready = 0;
    for (owner, base) in bases {
        if platform.map_mmio(base, 0x1000).is_err() {
            continue;
        }
        let mut registers = Mmio(base);
        // Saca el bloque del reinicio (registro privado de LPSS).
        if registers.read(0xFC) != i2c::COMPONENT {
            registers.write(0x804, 3);
            registers.write(0x204, 7);
        }
        if !i2c::start(&mut registers) {
            continue;
        }
        if let Some(device) = owner {
            nano_kernel::device::claimed(device, "lpss-i2c");
        }
        ready += 1;
        let _ = writeln!(Serial, "NANO i2c.bus=ready base={base:#x}");
        for chip in &state.chips {
            if chip.hid {
                if let Some(device) = Device::open(&mut registers, chip.address) {
                    let kind = if device.is_keyboard() {
                        "keyboard"
                    } else {
                        "pointer"
                    };
                    let _ = writeln!(Serial, "NANO i2c.hid={kind} id={}", chip.id.as_str());
                    state.active.push(Active {
                        bus: base,
                        device,
                        hid: Hid::default(),
                    });
                }
            } else {
                identify(&mut registers, chip, platform.tsc_khz);
            }
        }
    }
    // Lo que no respondió en ningún bus queda dicho: en un equipo sin puerto
    // serie es la única pista.
    if ready == 0 {
        let _ = writeln!(Serial, "NANO i2c.bus=none chips={}", state.chips.len());
    }
    for chip in state.chips.iter().filter(|c| c.hid) {
        if !state
            .active
            .iter()
            .any(|a| a.device.address == chip.address)
        {
            let _ = writeln!(
                Serial,
                "NANO i2c.hid=failed id={} address={:#04x}",
                chip.id.as_str(),
                chip.address
            );
        }
    }
    // Cada lectura ocupa el bus: cien veces por segundo bastan.
    state.period = platform.tsc_khz * 10;
}

/// Chips que no son de entrada: se leen registros, sin configurarlos.
fn identify(registers: &mut Mmio, chip: &Chip, tsc_khz: u64) {
    let mut byte = [0_u8; 2];
    let id = chip.id.as_str();
    let (name, found) = match id {
        // Acelerómetros Kionix: registro WHO_AM_I.
        "KIOX000A" | "KIOX010A" | "KIOX020A" | "KXCJ9000" | "KXCJ1008" => (
            "accelerometer",
            i2c::transfer(registers, chip.address, &[0x0F], &mut byte[..1]),
        ),
        // Códec Nuvoton: identificador en un registro de 16 bits. Sonar
        // necesita además el DSP de Intel con su firmware.
        "10508824" => (
            "audio-codec",
            i2c::transfer(registers, chip.address, &[0x00, 0x58], &mut byte),
        ),
        _ => return,
    };
    if !found {
        return;
    }
    let _ = writeln!(
        Serial,
        "NANO i2c.{name}={id} chip={:#06x}",
        u16::from_be_bytes(byte)
    );
    if name == "accelerometer" && i2c::accelerometer_start(registers, chip.address) {
        // Una muestra a 50 Hz tarda 20 ms.
        let _ = nano_driver::virtio::wait_ms(tsc_khz, 30, || false);
        if let Some([x, y, z]) = i2c::acceleration(registers, chip.address) {
            let _ = writeln!(Serial, "NANO i2c.acceleration={id} x={x} y={y} z={z}");
        }
    }
}

pub fn poll(mut event: impl FnMut(Event)) {
    let state = state();
    crate::spi::poll(&mut state.spi, &mut event);
    // SAFETY: instrucción siempre disponible en x86-64.
    let now = unsafe { core::arch::x86_64::_rdtsc() };
    if state.active.is_empty() || now < state.next {
        return;
    }
    state.next = now + state.period;
    for active in &mut state.active {
        match active.device.poll(&mut Mmio(active.bus)) {
            Some(Report::Keys(boot)) => active.hid.keyboard(&boot, &mut event),
            Some(Report::Pointer(pointer)) => event(pointer),
            None => {}
        }
    }
}
