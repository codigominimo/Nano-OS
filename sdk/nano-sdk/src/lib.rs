//! API de las aplicaciones de Nano OS: escribir en la terminal, leer los
//! argumentos y terminar. Solo depende de `nano-abi`.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//! nano_sdk::entry!(main);
//! fn main() -> u64 {
//!     nano_sdk::println!("hello");
//!     0
//! }
//! ```
#![no_std]

use core::arch::asm;
use core::fmt::{self, Write};
pub use nano_abi::{APP_ABI, ARGS_BYTES};
use nano_abi::{call, error};

/// Define el punto de entrada y anota la versión de la ABI en el ejecutable.
/// `$main` es un `fn() -> u64` que devuelve el código de salida.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[used]
        #[unsafe(link_section = ".note.nanoos")]
        static NANO_NOTE: $crate::Note = $crate::Note::CURRENT;

        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text._start")]
        extern "C" fn _start() -> ! {
            $crate::exit($main())
        }
    };
}

/// Nota ELF con la versión de la ABI con la que se compiló.
#[repr(C)]
pub struct Note {
    name_bytes: u32,
    value_bytes: u32,
    kind: u32,
    name: [u8; 8],
    abi: u32,
}

impl Note {
    pub const CURRENT: Note = Note {
        name_bytes: 7,
        value_bytes: 4,
        kind: 1,
        name: *b"NanoOS\0\0",
        abi: APP_ABI,
    };
}

/// # Safety
/// Los punteros que se pasen deben ser válidos para la llamada.
unsafe fn syscall(number: u64, first: u64, second: u64) -> u64 {
    let result;
    // SAFETY: el kernel conserva todos los registros salvo el del resultado.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        asm!(
            "int 0x30",
            inlateout("rax") number => result,
            in("rdi") first,
            in("rsi") second,
            in("rdx") 0_u64,
        );
        #[cfg(target_arch = "aarch64")]
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") first => result,
            in("x1") second,
            in("x2") 0_u64,
        );
        #[cfg(target_arch = "riscv64")]
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") first => result,
            in("a1") second,
            in("a2") 0_u64,
        );
    }
    result
}

/// Termina la aplicación. Por convenio, 0 es éxito.
pub fn exit(code: u64) -> ! {
    // SAFETY: sin punteros; no retorna.
    unsafe { syscall(call::EXIT, code, 0) };
    loop {
        core::hint::spin_loop();
    }
}

/// Cede el procesador.
pub fn yield_now() {
    // SAFETY: sin punteros.
    unsafe { syscall(call::YIELD, 0, 0) };
}

/// Escribe en la terminal que lanzó la aplicación. El kernel acepta trozos.
pub fn write(mut bytes: &[u8]) -> Result<(), Error> {
    while !bytes.is_empty() {
        let (pointer, length) = (bytes.as_ptr() as u64, bytes.len() as u64);
        // SAFETY: los bytes son válidos durante la llamada.
        let written = unsafe { syscall(call::WRITE, pointer, length) };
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

/// Lo escrito tras el nombre de la aplicación, tal cual.
pub fn args(buffer: &mut [u8; ARGS_BYTES]) -> &str {
    // SAFETY: el búfer es escribible y de esa longitud.
    let length = unsafe { syscall(call::ARGS, buffer.as_mut_ptr() as u64, ARGS_BYTES as u64) };
    let length = usize::try_from(length)
        .ok()
        .filter(|&n| n <= ARGS_BYTES)
        .unwrap_or(0);
    core::str::from_utf8(&buffer[..length]).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Un puntero fuera de la memoria de la aplicación.
    BadAddress,
    /// La llamada no está permitida a una aplicación.
    Denied,
    Other(u64),
}

impl Error {
    fn from_code(code: u64) -> Self {
        match code {
            error::BAD_ADDRESS => Error::BadAddress,
            error::DENIED => Error::Denied,
            other => Error::Other(other),
        }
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
    ($($arg:tt)*) => { $crate::print(core::format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::print!("{}\n", core::format_args!($($arg)*)) };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("{info}");
    exit(101)
}
