//! La terminal que lanzó la aplicación.

use crate::{Error, sys};
use core::fmt::{self, Write};
use nano_abi::call;

/// Escribe en la terminal. El kernel acepta trozos.
pub fn write(mut bytes: &[u8]) -> Result<(), Error> {
    while !bytes.is_empty() {
        let (pointer, length) = (bytes.as_ptr() as u64, bytes.len() as u64);
        // SAFETY: los bytes son válidos durante la llamada.
        let written = unsafe { sys::call(call::WRITE, pointer, length, 0) };
        match usize::try_from(written)
            .ok()
            .filter(|&n| n > 0 && n <= bytes.len())
        {
            Some(n) => bytes = &bytes[n..],
            None => return Err(Error::from_code(written)),
        }
    }
    Ok(())
}

/// Espera una línea tecleada en la consola, sin el salto final. Lo que no quepa
/// en `buffer` se pierde. [`Error::NoInput`] con Ctrl+D, o si la aplicación se
/// lanzó desde la ventana del escritorio, que aún no da entrada.
pub fn read_line(buffer: &mut [u8]) -> Result<&str, Error> {
    let (pointer, capacity) = (buffer.as_mut_ptr() as u64, buffer.len() as u64);
    // SAFETY: el búfer es escribible y de esa longitud.
    let length = unsafe { sys::call(call::READ_LINE, pointer, capacity, 0) };
    match usize::try_from(length).ok().filter(|&n| n <= buffer.len()) {
        Some(n) => Ok(core::str::from_utf8(&buffer[..n]).unwrap_or_default()),
        None => Err(Error::from_code(length)),
    }
}

/// La terminal, para usar con `write!`.
pub struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write(text.as_bytes()).map_err(|_| fmt::Error)
    }
}

#[doc(hidden)]
pub fn print(arguments: fmt::Arguments) {
    let _ = Console.write_fmt(arguments);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::console::print(core::format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::print!("{}\n", core::format_args!($($arg)*)) };
}
