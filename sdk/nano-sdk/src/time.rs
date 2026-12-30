//! Reloj y esperas, con una resolución de 10 ms.

use crate::sys;
use nano_abi::call;

/// Milisegundos desde el arranque.
pub fn millis() -> u64 {
    // SAFETY: sin punteros.
    unsafe { sys::call(call::CLOCK, 0, 0, 0) }
}

/// Duerme sin gastar procesador.
pub fn sleep(millis: u64) {
    // SAFETY: sin punteros.
    unsafe { sys::call(call::SLEEP, millis, 0, 0) };
}
