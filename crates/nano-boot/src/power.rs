//! Lo de la placa: apagado y reinicio por ACPI, botón de encendido, reloj y el
//! watchdog que ofrezca un controlador.

use crate::cpu::{inb, outb};
use crate::serial::Serial;
use crate::{Exclusive, timer};
use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_driver::Watchdog;
use nano_kernel::acpi::Fadt;
use nano_kernel::rtc;

/// Bit del botón de encendido en el estado PM1.
const POWER_BUTTON: u16 = 1 << 8;

struct State {
    fadt: Fadt,
    /// `SLP_TYP` de cada bloque para el estado S5.
    off: Option<(u8, u8)>,
    watchdog: Option<Watchdog>,
    /// El controlador que lo ofreció.
    owner: u64,
    /// Con el temporizador en marcha se puede esperar dormido.
    ready: bool,
}

static STATE: Exclusive<State> = Exclusive(UnsafeCell::new(State {
    fadt: Fadt::EMPTY,
    off: None,
    watchdog: None,
    owner: 0,
    ready: false,
}));

fn state() -> &'static mut State {
    // SAFETY: un solo procesador; ninguna referencia sobrevive a la llamada.
    unsafe { &mut *STATE.0.get() }
}

fn inw(port: u16) -> u16 {
    let value;
    // SAFETY: puerto ACPI que declara la placa.
    unsafe { asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack)) };
    value
}

fn outw(port: u16, value: u16) {
    // SAFETY: como en `inw`.
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack)) };
}

/// Guarda lo que dicen las tablas y pasa la placa a modo ACPI.
pub fn set(fadt: Fadt, off: Option<(u8, u8)>) {
    let state = state();
    state.fadt = fadt;
    state.off = off;
    let control = fadt.pm1a_control;
    if control != 0 && fadt.smi_command != 0 && fadt.acpi_enable != 0 && inw(control) & 1 == 0 {
        outb(fadt.smi_command, fadt.acpi_enable);
        for _ in 0..1_000_000 {
            if inw(control) & 1 != 0 {
                break;
            }
        }
    }
    // Borrar una pulsación anterior al arranque.
    if fadt.pm1a_event != 0 {
        outw(fadt.pm1a_event, POWER_BUTTON);
    }
    // Sin habilitarlo, la placa no anota la pulsación. La interrupción que
    // pediría sigue enmascarada: se mira desde el temporizador.
    if fadt.pm1a_enable != 0 {
        outw(fadt.pm1a_enable, POWER_BUTTON);
    }
}

/// El temporizador ya interrumpe.
pub fn start() {
    state().ready = true;
}

pub fn ready() -> bool {
    state().ready
}

/// Si se pulsó el botón de encendido, apaga.
pub fn check_button() {
    let port = state().fadt.pm1a_event;
    if port != 0 && state().off.is_some() && inw(port) & POWER_BUTTON != 0 {
        outw(port, POWER_BUTTON);
        let _ = writeln!(Serial, "NANO poweroff reason=button");
        off();
    }
}

pub fn off() -> ! {
    watch(false);
    crate::hardware::shutdown();
    let state = state();
    if let Some((first, second)) = state.off {
        let sleep = |kind: u8| u16::from(kind) << 10 | 1 << 13;
        outw(state.fadt.pm1a_control, sleep(first) | 1);
        if state.fadt.pm1b_control != 0 {
            outw(state.fadt.pm1b_control, sleep(second) | 1);
        }
    }
    loop {
        // SAFETY: detener la CPU no afecta a la memoria.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Registro de reinicio de la placa, si es un puerto.
pub fn reset() {
    if let Some((port, value)) = state().fadt.reset {
        outb(port, value);
    }
}

pub fn register(watchdog: Watchdog) {
    let state = state();
    if state.watchdog.is_none() {
        (state.watchdog, state.owner) = (Some(watchdog), nano_driver::stops::current());
    }
}

/// Deja de usar el watchdog de `owner`, que se va a retirar.
pub fn forget(owner: u64) {
    if state().owner == owner {
        watch(false);
        state().watchdog = None;
    }
}

/// Alimenta el watchdog (armándolo la primera vez) o lo para.
pub fn watch(run: bool) {
    if let Some(watchdog) = state().watchdog {
        (watchdog.feed)(watchdog.state, run);
    }
}

fn cmos(register: u8) -> u8 {
    outb(0x70, register);
    inb(0x71)
}

/// La hora del reloj de la placa, si tiene uno que diga algo coherente.
pub fn clock() -> Option<rtc::DateTime> {
    let read = || {
        // Sin actualización en curso, con un límite por si no hay reloj.
        for _ in 0..100_000 {
            if cmos(0x0A) & 0x80 == 0 {
                break;
            }
        }
        let century = match state().fadt.century {
            0 => 0,
            register => cmos(register),
        };
        let raw = [0, 2, 4, 7, 8, 9].map(cmos);
        [raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], century]
    };
    // Dos lecturas iguales descartan un cambio a mitad.
    let mut raw = read();
    for _ in 0..3 {
        let again = read();
        if again == raw {
            break;
        }
        raw = again;
    }
    rtc::decode(raw, cmos(0x0B))
}

/// Escribe en la consola la hora del reloj de la placa.
pub fn report_time() {
    if let Some(t) = clock() {
        let _ = writeln!(
            Serial,
            "NANO time={:04}-{:02}-{:02}T{:02}:{:02}:{:02} source=rtc",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        );
    }
}

/// Espera sin gastar CPU a que se pulse el botón: el temporizador lo mira.
pub fn halt() -> ! {
    loop {
        check_button();
        timer::idle();
    }
}
