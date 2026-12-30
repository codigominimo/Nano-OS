//! Teclado y ratón, mientras se tiene la pantalla. Solo pulsaciones: no avisa
//! al soltar una tecla. Ctrl+C no llega: para la aplicación.

use crate::sys;
use nano_abi::{call, input};

pub use input::{Event, key};

fn read(number: u64) -> Option<Event> {
    // SAFETY: sin punteros.
    input::unpack(unsafe { sys::call(number, 0, 0, 0) })
}

/// El siguiente evento, si ya hay alguno.
pub fn poll() -> Option<Event> {
    read(call::INPUT_POLL)
}

/// Espera al siguiente evento. `None` si no se tiene la pantalla.
pub fn wait() -> Option<Event> {
    read(call::INPUT_WAIT)
}
