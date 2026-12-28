//! Interrupciones de dispositivos: MSI o MSI-X al APIC local. El temporizador sigue en
//! el PIC.

use crate::hardware::Ports;
use crate::modules::Platform;
use crate::serial::Serial;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};
use nano_driver::irq::{Handler, Served};
use nano_kernel::acpi::Processors;
use nano_kernel::pci::{self, ConfigSpace};

const APIC: u64 = 0xFEE0_0000;
const END: u64 = APIC + 0xB0;
const SPURIOUS: u64 = APIC + 0xF0;
/// El último vector queda para las espurias.
const FIRST: u32 = 50;
const LAST: u32 = 57;

static NEXT: AtomicU32 = AtomicU32::new(FIRST);
static IDE_CHANNELS: AtomicU32 = AtomicU32::new(0);
/// Dirección del IOAPIC, o 0: entonces las líneas van por el PIC.
static IO_APIC: AtomicU32 = AtomicU32::new(0);
/// Líneas ISA que se encaminan por el IOAPIC, un bit cada una.
static ROUTED: AtomicU32 = AtomicU32::new(0);
/// Entrada y banderas de cada línea, según la MADT.
static ENTRIES: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];

/// Lo que dice la MADT. Bits 0-7 la entrada, 8-23 las banderas.
pub fn io_apic(found: &Processors) {
    IO_APIC.store(found.io_apic, Ordering::Relaxed);
    for (line, slot) in found.overrides.iter().enumerate() {
        let (gsi, flags) = slot.map_or((line as u32, 0), |(_, gsi, flags)| (gsi, flags));
        ENTRIES[line].store(gsi & 0xFF | u32::from(flags) << 8, Ordering::Relaxed);
    }
}

/// Escribe la entrada del IOAPIC de `line`.
fn redirect(line: u32, level: bool, masked: bool) {
    let base = u64::from(IO_APIC.load(Ordering::Relaxed));
    let entry = ENTRIES[line as usize].load(Ordering::Relaxed);
    let (gsi, flags) = (entry & 0xFF, entry >> 8);
    // Polaridad 3: activa a nivel bajo.
    let low = u32::from(flags & 3 == 3);
    let value = (crate::timer::FIRST_VECTOR + line)
        | low << 13
        | u32::from(level) << 15
        | u32::from(masked) << 16;
    for (index, value) in [(0x11 + 2 * gsi, 0), (0x10 + 2 * gsi, value)] {
        // SAFETY: los dos registros del IOAPIC, mapeados antes de usarlos.
        unsafe {
            write_volatile(register_of(base), index);
            write_volatile(register_of(base + 0x10), value);
        }
    }
}

/// Abre la línea por el IOAPIC si lo hay; si no, por el PIC.
fn open_line(platform: &mut Platform, line: u32, level: bool) {
    let base = u64::from(IO_APIC.load(Ordering::Relaxed));
    if base != 0 && enable_apic(platform) && platform.map_mmio(base, 0x20).is_ok() {
        ROUTED.fetch_or(1 << line, Ordering::Relaxed);
        redirect(line, level, false);
    } else {
        crate::timer::unmask(line as u8, level);
    }
}

/// `true` si la línea llegó por el IOAPIC y ya queda atendida.
pub fn routed(vector: u32) -> bool {
    let line = vector.wrapping_sub(crate::timer::FIRST_VECTOR);
    if line >= 16 || ROUTED.load(Ordering::Relaxed) & 1 << line == 0 {
        return false;
    }
    match nano_driver::irq::dispatch(vector) {
        Served::First(vendor, id) => report(vector, vendor, id),
        Served::Nobody => redirect(line, true, true),
        Served::Again => {}
    }
    // SAFETY: el APIC se mapeó al abrir la línea.
    unsafe { write_volatile(register_of(END), 0) };
    true
}

fn enable_apic(platform: &mut Platform) -> bool {
    if platform.map_mmio(APIC, 0x1000).is_err() {
        return false;
    }
    // SAFETY: registro del APIC local, recién mapeado.
    let spurious = unsafe { read_volatile(register_of(SPURIOUS)) };
    // SAFETY: activa el APIC sin tocar las líneas del PIC.
    unsafe { write_volatile(register_of(SPURIOUS), spurious & !0xFF | 0x100 | LAST) };
    true
}

fn register_of(at: u64) -> *mut u32 {
    at as *mut u32
}

/// Encamina las interrupciones de `device` hacia `handler`.
pub fn attach(platform: &mut Platform, device: pci::Device, state: u64, handler: Handler) -> bool {
    let vector = NEXT.load(Ordering::Relaxed);
    if vector >= LAST || !enable_apic(platform) {
        return false;
    }
    let write = |ports: &mut Ports, offset, value| {
        ports.write(device.bus, device.device, device.function, offset, value);
    };
    // Al procesador 0, que es el único.
    let enabled = pci::enable_msi(&mut Ports, write, device, APIC as u32, vector as u16)
        || msix(platform, device, vector);
    if !enabled {
        return line(platform, device, state, handler);
    }
    if !nano_driver::irq::register(vector, (device.vendor, device.id), state, handler) {
        return false;
    }
    NEXT.store(vector + 1, Ordering::Relaxed);
    true
}

/// MSI-X: la primera entrada de la tabla, que está en una BAR del dispositivo.
fn msix(platform: &mut Platform, device: pci::Device, vector: u32) -> bool {
    let Some(table) = pci::msix_table(&mut Ports, device) else {
        return false;
    };
    if platform.map_mmio(table, 16).is_err() {
        return false;
    }
    for (index, value) in [APIC as u32, 0, vector, 0].into_iter().enumerate() {
        // SAFETY: primera entrada de la tabla, recién mapeada.
        unsafe { write_volatile(register_of(table + 4 * index as u64), value) };
    }
    let write = |ports: &mut Ports, offset, value| {
        ports.write(device.bus, device.device, device.function, offset, value);
    };
    pci::enable_msix(&mut Ports, write, device)
}

/// Sin mensajes queda la patilla: la línea ISA que el firmware dejó anotada en
/// la configuración. Llega por el IOAPIC o, si no hay, por el PIC. Las entradas
/// 16 a 23 pedirían leer `_PRT` del AML y no se usan.
fn line(platform: &mut Platform, device: pci::Device, state: u64, handler: Handler) -> bool {
    let (bus, slot, function) = (device.bus, device.device, device.function);
    let register = Ports.read(bus, slot, function, 0x3C);
    let (line, pin) = (register & 0xFF, register >> 8 & 0xFF);
    if pin == 0 && (device.class, device.subclass) == (0x01, 0x01) {
        return ide(platform, device, state, handler);
    }
    // Las del temporizador, el teclado, la cascada y el reloj no son de PCI.
    if pin == 0 || !(3..16).contains(&line) || line == 8 {
        return false;
    }
    let source = crate::timer::FIRST_VECTOR + line;
    if !nano_driver::irq::register(source, (device.vendor, device.id), state, handler) {
        return false;
    }
    // Bit 10: INTx desactivada.
    let command = register_of_command(device) & !(1 << 10);
    Ports.write(bus, slot, function, 4, command);
    open_line(platform, line, true);
    true
}

/// IDE en compatibilidad usa las líneas ISA 14 y 15, por flanco: la primera
/// petición es del canal principal.
fn ide(platform: &mut Platform, device: pci::Device, state: u64, handler: Handler) -> bool {
    let line = 14 + IDE_CHANNELS.fetch_add(1, Ordering::Relaxed);
    if line > 15 {
        return false;
    }
    let source = crate::timer::FIRST_VECTOR + line;
    if !nano_driver::irq::register(source, (device.vendor, device.id), state, handler) {
        return false;
    }
    open_line(platform, line, false);
    true
}

fn register_of_command(device: pci::Device) -> u32 {
    Ports.read(device.bus, device.device, device.function, 4) & 0xFFFF
}

/// Una línea del PIC: la atienden sus controladores, y si ninguno la reconoce se
/// calla para que no se repita sin fin.
pub fn line_interrupt(vector: u32) {
    match nano_driver::irq::dispatch(vector) {
        Served::First(vendor, id) => report(vector, vendor, id),
        Served::Nobody => crate::timer::mask((vector - crate::timer::FIRST_VECTOR) as u8),
        Served::Again => {}
    }
}

fn report(source: u32, vendor: u16, id: u16) {
    let _ = writeln!(
        Serial,
        "NANO irq=ok source={source} device={vendor:04x}:{id:04x}"
    );
}

pub fn interrupt(vector: u32) {
    if vector == LAST {
        return;
    }
    if let Served::First(vendor, id) = nano_driver::irq::dispatch(vector) {
        report(vector, vendor, id);
    }
    // SAFETY: el APIC se mapeó antes de dar el primer vector.
    unsafe { write_volatile(register_of(END), 0) };
}
