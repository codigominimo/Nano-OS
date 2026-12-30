//! API de las aplicaciones de Nano OS. Solo depende de `nano-abi`.
//!
//! - [`console`]: escribir en la terminal y leer líneas.
//! - [`memory`]: pedir memoria; con él, `extern crate alloc` da `Vec`,
//!   `String` y `Box`.
//! - [`display`]: la pantalla entera (`display`).
//! - [`input`]: teclado y ratón.
//! - [`time`]: reloj y esperas.
//! - [`fs`]: listar, leer y escribir archivos (`files.read`, `files.write`).
//! - [`process`]: argumentos, código de salida y ceder el procesador.
//!
//! Lo que aún no existe para una aplicación (procesos hijos,
//! IPC, ventanas, audio, red) no tiene módulo: ver `docs/SDK.es.md`.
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

mod sys;

pub mod console;
pub mod display;
pub mod fs;
pub mod input;
pub mod memory;
pub mod process;
pub mod time;

pub use console::{Console, write};
pub use nano_abi::{APP_ABI, ARGS_BYTES};
pub use process::{args, exit, yield_now};

use nano_abi::error;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Un puntero fuera de la memoria de la aplicación.
    BadAddress,
    /// La llamada no está permitida: falta declarar el permiso.
    Denied,
    /// No existe, o la ruta no es absoluta.
    NotFound,
    /// No hay consola que leer, o se pulsó Ctrl+D.
    NoInput,
    /// El disco falla o el volumen está dañado.
    Io,
    /// La ruta es demasiado larga.
    TooBig,
    /// El volumen está lleno.
    Full,
    /// Ya existe.
    Exists,
    /// La carpeta no está vacía.
    NotEmpty,
    /// El sistema de archivos del volumen no sabe hacerlo.
    Unsupported,
    /// No hay pantalla, o la tiene otro programa.
    NoDisplay,
    Other(u64),
}

impl Error {
    fn from_code(code: u64) -> Self {
        match code {
            error::BAD_ADDRESS => Error::BadAddress,
            error::DENIED => Error::Denied,
            error::NOT_FOUND => Error::NotFound,
            error::NO_INPUT => Error::NoInput,
            error::IO => Error::Io,
            error::TOO_BIG => Error::TooBig,
            error::FULL => Error::Full,
            error::EXISTS => Error::Exists,
            error::NOT_EMPTY => Error::NotEmpty,
            error::UNSUPPORTED => Error::Unsupported,
            error::NO_DISPLAY => Error::NoDisplay,
            other => Error::Other(other),
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(match self {
            Error::BadAddress => "bad address",
            Error::Denied => "permission denied",
            Error::NotFound => "no such file or directory",
            Error::NoInput => "no input",
            Error::Io => "input/output error",
            Error::TooBig => "too big",
            Error::Full => "no space left on device",
            Error::Exists => "file exists",
            Error::NotEmpty => "directory not empty",
            Error::Unsupported => "not supported on this volume",
            Error::NoDisplay => "no display",
            Error::Other(_) => "unknown error",
        })
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("{info}");
    exit(101)
}
