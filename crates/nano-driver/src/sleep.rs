//! Esperar dormido la interrupción de un dispositivo que se calla escribiendo en
//! un registro: lo comparten los controladores de disco.

use crate::Host;
use crate::virtio::{Bus, sleep_ms};
use core::ptr::{read_volatile, write_volatile};

/// Qué mirar y qué escribir. Vive en un marco propio, que es el estado que
/// recibe el manejador.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Registers {
    /// Registro de 32 bits con lo pendiente, y los bits que interesan.
    pub status: u64,
    pub pending: u32,
    /// Lo que se escribe para admitir el aviso y para callarlo.
    pub enable: u64,
    pub on: u32,
    pub off: u32,
}

#[repr(C)]
struct State {
    registers: Registers,
    /// Hay una orden en marcha: solo entonces el aviso puede ser nuestro.
    armed: u32,
}

#[derive(Clone, Copy)]
pub struct Sleeper {
    state: *mut State,
    wait: extern "C" fn(),
}

extern "C" fn interrupt(state: u64) -> bool {
    let state = state as *mut State;
    // SAFETY: marco propio que `Sleeper::new` rellenó; los registros que nombra
    // son los del dispositivo, ya mapeados.
    unsafe {
        let registers = (&raw const (*state).registers).read_volatile();
        let ours = (&raw const (*state).armed).read_volatile() != 0
            && (registers.pending == 0
                || read_volatile(registers.status as *const u32) & registers.pending != 0);
        if ours {
            (&raw mut (*state).armed).write_volatile(0);
            write_volatile(registers.enable as *mut u32, registers.off);
        }
        ours
    }
}

impl Sleeper {
    /// Deja el aviso callado y lo encamina. `None` si no puede ser: se sigue
    /// sondeando.
    pub fn new(host: &Host, platform: &mut impl Bus, registers: Registers) -> Option<Self> {
        let state = platform.page()? as *mut State;
        // SAFETY: marco recién reservado; `enable` es un registro mapeado.
        unsafe {
            state.write_volatile(State {
                registers,
                armed: 0,
            });
            write_volatile(registers.enable as *mut u32, registers.off);
        }
        (host.on_interrupt)(host.context, state as u64, interrupt).then_some(Self {
            state,
            wait: host.wait,
        })
    }

    /// Por mensaje el aviso es solo suyo: no se mira el estado. Para quien no
    /// lo refleja en ese modo.
    pub fn exclusive(&self) {
        // SAFETY: como en `interrupt`.
        unsafe { (&raw mut (*self.state).registers.pending).write_volatile(0) };
    }

    /// Antes de dar la orden: admite el siguiente aviso.
    pub fn arm(&self) {
        // SAFETY: como en `interrupt`.
        unsafe {
            let registers = (&raw const (*self.state).registers).read_volatile();
            (&raw mut (*self.state).armed).write_volatile(1);
            write_volatile(registers.enable as *mut u32, registers.on);
        }
    }
}

/// [`Sleeper::arm`], si lo hay.
pub fn arm(sleeper: Option<Sleeper>) {
    if let Some(sleeper) = sleeper {
        sleeper.arm();
    }
}

/// Espera a `ready`, dormido si hay quien despierte.
pub fn until(
    sleeper: Option<Sleeper>,
    tsc_khz: u64,
    milliseconds: u64,
    ready: impl FnMut() -> bool,
) -> Option<()> {
    sleep_ms(sleeper.map(|s| s.wait), tsc_khz, milliseconds, ready).ok()
}
