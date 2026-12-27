//! Teclado de matriz sobre un GPIO PL061, si el árbol de dispositivos declara
//! los dos. **Sin probar en ningún equipo.**

use crate::{Exclusive, arch, println};
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use nano_abi::input::Event;
use nano_kernel::input::Hid;
use nano_kernel::matrix::{Gpio, Keypad, Scanner};

/// Registros del PL061.
struct Pl061(u64);

impl Gpio for Pl061 {
    fn outputs(&mut self, mask: u8) {
        // SAFETY: registro de dirección, en la página mapeada del GPIO.
        unsafe { write_volatile((self.0 + 0x400) as *mut u32, u32::from(mask)) };
    }

    fn set(&mut self, mask: u8, values: u8) {
        // La dirección del acceso dice qué bits cambian.
        let at = self.0 + (u64::from(mask) << 2);
        // SAFETY: como en `outputs`.
        unsafe { write_volatile(at as *mut u32, u32::from(values)) };
    }

    fn get(&mut self) -> u8 {
        // SAFETY: como en `outputs`.
        unsafe { read_volatile((self.0 + 0x3FC) as *const u32) as u8 }
    }
}

struct State {
    keypad: Option<(u64, Keypad)>,
    scanner: Scanner,
    hid: Option<Hid>,
    next: u64,
}

static STATE: Exclusive<State> = Exclusive(UnsafeCell::new(State {
    keypad: None,
    scanner: Scanner::EMPTY,
    hid: None,
    next: 0,
}));

pub fn start(found: Option<(u64, Keypad)>) {
    if found.is_some() {
        println!("NANO input.matrix=ready");
    }
    // SAFETY: un solo procesador y nadie sondea todavía.
    unsafe { &mut *STATE.0.get() }.keypad = found;
}

/// Recorre la matriz como mucho cien veces por segundo.
pub fn poll(frequency: u64, event: impl FnMut(Event)) {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    let state = unsafe { &mut *STATE.0.get() };
    let Some((base, keypad)) = state.keypad else {
        return;
    };
    let now = arch::counter();
    if now < state.next {
        return;
    }
    state.next = now + frequency / 100;
    if let Some(report) = state.scanner.scan(&keypad, &mut Pl061(base)) {
        state.hid.get_or_insert_default().keyboard(&report, event);
    }
}
