//! Temporizador: PIT (IRQ0) a través del PIC 8259. Ambos se manejan por puertos,
//! sin ACPI ni MMIO; el APIC llegará con el inventario de hardware.

use crate::cpu::{inb, outb, rdtsc};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const HZ: u64 = 100;
/// El vector de la línea 0 del PIC.
pub const FIRST_VECTOR: u32 = 32;
const PIT_HZ: u64 = 1_193_182;

static TICKS: AtomicU64 = AtomicU64::new(0);
/// El PIC ya está reubicado: se pueden abrir las interrupciones.
static READY: AtomicBool = AtomicBool::new(false);

/// Reubica el PIC en los vectores 32..48, deja solo IRQ0 y programa el PIT.
pub fn init() {
    for (port, value) in [
        (0x20, 0x11),
        (0xA0, 0x11),
        (0x21, 0x20), // base del maestro
        (0xA1, 0x28), // base del esclavo
        (0x21, 0x04),
        (0xA1, 0x02),
        (0x21, 0x01),
        (0xA1, 0x01),
        (0x21, 0xFE), // solo IRQ0
        (0xA1, 0xFF),
    ] {
        outb(port, value);
    }
    let divisor = (PIT_HZ / HZ) as u16;
    outb(0x43, 0x36);
    outb(0x40, divisor as u8);
    outb(0x40, (divisor >> 8) as u8);
    READY.store(true, Ordering::Relaxed);
}

/// Máscara de `line` en su PIC: puerto y bit.
fn mask_of(line: u8) -> (u16, u8) {
    if line < 8 {
        (0x21, 1 << line)
    } else {
        (0xA1, 1 << (line - 8))
    }
}

pub fn unmask(line: u8, level: bool) {
    // Las de PCI son por nivel y las ISA por flanco: registro ELCR del chipset.
    let elcr = if line < 8 { 0x4D0 } else { 0x4D1 };
    let (port, bit) = mask_of(line);
    if level {
        outb(elcr, inb(elcr) | bit);
    }
    outb(port, inb(port) & !bit);
    if line >= 8 {
        // La cascada.
        outb(0x21, inb(0x21) & !(1 << 2));
    }
}

pub fn mask(line: u8) {
    let (port, bit) = mask_of(line);
    outb(port, inb(port) | bit);
}

/// El `wait` de los controladores.
pub extern "C" fn wait() {
    if READY.load(Ordering::Relaxed) {
        idle();
    }
}

/// Deja entrar lo pendiente sin dormir, para quien sondea dentro del kernel.
pub fn service() {
    if READY.load(Ordering::Relaxed) {
        // SAFETY: hay manejadores; `nop` da la ocasión tras `sti`.
        unsafe { asm!("sti", "nop", "cli", options(nomem, nostack)) };
    }
}

pub fn interrupt(vector: u8) {
    // Las del IOAPIC se reconocen en el APIC, no en el PIC.
    if crate::irq::routed(u32::from(vector)) {
        return;
    }
    if vector == 32 {
        TICKS.fetch_add(1, Ordering::Relaxed);
    }
    // Las espurias (IRQ7 e IRQ15) no se reconocen en el PIC que las emite.
    let spurious = |command: u16| {
        outb(command, 0x0B); // leer el registro de servicio
        inb(command) & 0x80 == 0
    };
    if vector == 39 && spurious(0x20) {
        return;
    }
    // Antes de reconocerla: el controlador retira el nivel.
    if vector > 32 && !(vector == 47 && spurious(0xA0)) {
        crate::irq::line_interrupt(u32::from(vector));
    }
    if vector >= 40 && !(vector == 47 && spurious(0xA0)) {
        outb(0xA0, 0x20);
    }
    outb(0x20, 0x20);
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Detiene la CPU hasta la siguiente interrupción. Requiere [`init`].
pub fn idle() {
    // SAFETY: hay manejadores para el PIC; `sti` surte efecto tras `hlt`, así
    // que la interrupción no puede perderse.
    unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
}

/// Espera `count` ticks con las interrupciones activas. Devuelve los ciclos de
/// TSC transcurridos entre ticks, o `None` si no llegan antes de `limit` ciclos.
///
/// # Safety
/// La IDT y [`init`] deben estar listos.
pub unsafe fn wait_ticks(count: u64, limit: u64) -> Option<u64> {
    let start = rdtsc();
    let wait_until = |tick: u64| {
        while TICKS.load(Ordering::Relaxed) < tick {
            if rdtsc() - start > limit {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    };
    // SAFETY: hay manejador para todos los vectores del PIC.
    unsafe { asm!("sti", options(nomem, nostack)) };
    // El primer tick llega a mitad de un periodo: se mide desde él.
    let first = TICKS.load(Ordering::Relaxed) + 1;
    let elapsed = wait_until(first)
        .then(rdtsc)
        .and_then(|from| wait_until(first + count).then(|| rdtsc() - from));
    // SAFETY: vuelve al estado previo.
    unsafe { asm!("cli", options(nomem, nostack)) };
    elapsed
}
