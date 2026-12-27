//! El proceso de la aplicación.

use crate::sys;
use nano_abi::{ARGS_BYTES, call};

/// Termina la aplicación. Por convenio, 0 es éxito.
pub fn exit(code: u64) -> ! {
    // SAFETY: sin punteros; no retorna.
    unsafe { sys::call(call::EXIT, code, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

/// Cede el procesador.
pub fn yield_now() {
    // SAFETY: sin punteros.
    unsafe { sys::call(call::YIELD, 0, 0, 0) };
}

/// Lo escrito tras el nombre de la aplicación, tal cual.
pub fn args(buffer: &mut [u8; ARGS_BYTES]) -> &str {
    let (pointer, capacity) = (buffer.as_mut_ptr() as u64, ARGS_BYTES as u64);
    // SAFETY: el búfer es escribible y de esa longitud.
    let length = unsafe { sys::call(call::ARGS, pointer, capacity, 0) };
    let length = usize::try_from(length)
        .ok()
        .filter(|&n| n <= ARGS_BYTES)
        .unwrap_or(0);
    core::str::from_utf8(&buffer[..length]).unwrap_or_default()
}
