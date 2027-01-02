//! Contrato entre el kernel y los programas de usuario. Solo números: no expone
//! tipos de Rust.
//!
//! Llamada en x86-64: `int 0x30` con el número en `rax`, argumentos en `rdi`,
//! `rsi` y `rdx`, y el resultado en `rax`. En ARM64, `svc #0` con el número en
//! `x8` y lo demás en `x0`-`x2`; en RISC-V, `ecall` con `a7` y `a0`-`a2`. Los
//! demás registros se conservan.
#![no_std]

pub mod ids;
pub mod style;
pub mod web;

/// Los textos que ve el usuario salen en inglés; `NANO_LANG=es` compila en
/// castellano. Los diagnósticos van siempre en inglés.
pub const SPANISH: bool =
    matches!(option_env!("NANO_LANG"), Some(l) if matches!(l.as_bytes(), b"es"));

/// `tr!(inglés, castellano)`: el texto del idioma elegido al compilar.
#[macro_export]
macro_rules! tr {
    ($en:expr, $es:expr) => {
        if $crate::SPANISH { $es } else { $en }
    };
}

pub const VERSION: u64 = 4;
/// ABI de las aplicaciones que se cargan desde disco, anotada en cada
/// ejecutable. Añadir llamadas sube [`APP_ABI`]; un cambio incompatible sube
/// también [`APP_ABI_MIN`].
pub const APP_ABI: u32 = 5;
pub const APP_ABI_MIN: u32 = 1;
/// Lo más largo de los argumentos de una aplicación.
pub const ARGS_BYTES: usize = LINE_BYTES;
/// Lo más largo de una ruta que pide una aplicación.
pub const PATH_BYTES: usize = 512;
/// El búfer de `LIST`.
pub const LIST_BYTES: usize = 1024;

/// La base de usuario en x86-64 o en las demás arquitecturas.
pub const fn user_base(x86_64: bool) -> u64 {
    if x86_64 {
        0x4000_0000_0000
    } else {
        0x20_0000_0000
    }
}

/// Los programas se enlazan y cargan a partir de aquí (entrada 128 de la PML4).
#[cfg(target_arch = "x86_64")]
pub const USER_BASE: u64 = user_base(true);
#[cfg(target_arch = "x86_64")]
pub const USER_END: u64 = USER_BASE + (1 << 39);
/// En ARM64 y RISC-V las direcciones tienen 39 bits.
#[cfg(not(target_arch = "x86_64"))]
pub const USER_BASE: u64 = user_base(false);
#[cfg(not(target_arch = "x86_64"))]
pub const USER_END: u64 = USER_BASE + (128 << 30);
/// Lo más que puede crecer la pila de un programa, bajo [`USER_END`]. Solo se
/// le da la memoria que toca.
pub const STACK_ROOM: u64 = 256 << 20;
/// Dónde aparece la pantalla en el proceso que la abre. Antes va la imagen del
/// programa.
pub const DISPLAY_BASE: u64 = USER_BASE + (32 << 30);
/// Dónde aparece el modelo en el proceso que lo abre.
pub const MODEL_BASE: u64 = USER_BASE + (33 << 30);
/// La memoria que pide una aplicación mientras se ejecuta, hasta [`HEAP_END`].
pub const HEAP_BASE: u64 = USER_BASE + (65 << 30);
pub const HEAP_END: u64 = USER_END - (1 << 30);
/// Un evento es un número: clase en los bits 56..64; el resto según la clase.
pub mod input {
    const KEY: u64 = 1;
    const MOUSE: u64 = 2;
    const POINTER: u64 = 3;

    /// Los códigos de las teclas que no son caracteres.
    pub mod key {
        pub const BACKSPACE: u8 = 8;
        pub const ESCAPE: u8 = 27;
        pub const LEFT: u8 = 2;
        pub const RIGHT: u8 = 6;
        pub const DOWN: u8 = 14;
        pub const UP: u8 = 16;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Event {
        /// ASCII; 27 es Escape y 8 retroceso.
        Key(u8),
        /// Movimiento relativo (y hacia abajo) y botones (1 = izquierdo).
        Mouse { dx: i16, dy: i16, buttons: u8 },
        /// Posición absoluta: de 0 a 32767 en cada eje de la pantalla.
        Pointer { x: u16, y: u16, buttons: u8 },
    }

    pub fn pack(event: Event) -> u64 {
        match event {
            Event::Key(key) => (KEY << 56) | u64::from(key),
            Event::Mouse { dx, dy, buttons } => {
                (MOUSE << 56)
                    | u64::from(buttons)
                    | (u64::from(dx as u16) << 16)
                    | (u64::from(dy as u16) << 32)
            }
            Event::Pointer { x, y, buttons } => {
                (POINTER << 56) | u64::from(buttons) | (u64::from(x) << 16) | (u64::from(y) << 32)
            }
        }
    }

    pub fn unpack(value: u64) -> Option<Event> {
        match value >> 56 {
            KEY => Some(Event::Key(value as u8)),
            MOUSE => Some(Event::Mouse {
                dx: (value >> 16) as u16 as i16,
                dy: (value >> 32) as u16 as i16,
                buttons: value as u8,
            }),
            POINTER => Some(Event::Pointer {
                x: (value >> 16) as u16,
                y: (value >> 32) as u16,
                buttons: value as u8,
            }),
            _ => None,
        }
    }
}

/// Tamaños máximos de una petición y una respuesta de red.
pub const REQUEST_BYTES: usize = 1024;
pub const RESPONSE_BYTES: usize = 4096;
/// Tamaño máximo de un mensaje.
pub const MESSAGE_BYTES: usize = 64;

/// Lo que puede ocupar la respuesta a una orden.
pub const OUTPUT_BYTES: usize = 1024;
/// Lo más largo de una orden, como en la terminal de Linux.
pub const LINE_BYTES: usize = 4096;

pub mod call {
    /// `rdi`, `rsi`: una orden de la consola; `rdx`: búfer de
    /// [`super::OUTPUT_BYTES`] para la respuesta, cuya longitud devuelve. Solo
    /// para quien tiene la pantalla.
    pub const COMMAND: u64 = 11;
    /// `rdi`, `rsi`: texto y longitud, a la terminal de la aplicación. Devuelve
    /// cuántos bytes aceptó.
    pub const WRITE: u64 = 12;
    /// `rdi`, `rsi`: búfer y capacidad. Copia los argumentos y devuelve cuántos.
    pub const ARGS: u64 = 13;
    /// `rdi`: dónde escribir la longitud (`u64`). Mapea el modelo, de solo
    /// lectura, y devuelve su dirección, [`super::MODEL_BASE`].
    pub const MODEL_OPEN: u64 = 10;
    /// `rdi`, `rsi`: búfer y capacidad. Bloquea hasta que se teclee una línea
    /// en la consola y devuelve su longitud. `error::NO_INPUT` si no hay
    /// consola o se pulsa Ctrl+D. Desde ABI 2.
    pub const READ_LINE: u64 = 14;
    /// `rdi`, `rsi`: ruta absoluta y longitud; `rdx`: 16 bytes, dos `u64`:
    /// clase (0 archivo, 1 carpeta) y tamaño. Permiso `files.read`. Desde ABI 2.
    pub const STAT: u64 = 15;
    /// `rdi`: ruta; `rsi`: longitud en los 32 bits bajos y entradas que saltar
    /// en los altos; `rdx`: búfer de [`super::LIST_BYTES`]. Escribe líneas
    /// `d|f <tamaño> <nombre>` enteras y devuelve sus bytes; 0 es que no hay
    /// más. Permiso `files.read`. Desde ABI 2.
    pub const LIST: u64 = 16;
    /// `rdi`, `rsi`: ruta absoluta y longitud; `rdx`: tres `u64`: búfer, su
    /// capacidad y posición en el archivo. Devuelve los bytes copiados; 0 es
    /// el final. Permiso `files.read`. Desde ABI 3.
    pub const READ_FILE: u64 = 17;
    /// Como [`READ_FILE`], con los datos y su longitud (la posición se ignora):
    /// crea o sustituye el archivo entero. Permiso `files.write`. Desde ABI 3.
    pub const WRITE_FILE: u64 = 18;
    /// Como [`WRITE_FILE`], pero añade al final. Desde ABI 3.
    pub const APPEND_FILE: u64 = 19;
    /// Borra un archivo o una carpeta vacía. Argumentos como [`WRITE_FILE`],
    /// sin usar los datos. Permiso `files.write`. Desde ABI 3.
    pub const REMOVE: u64 = 20;
    /// Crea una carpeta, con los argumentos de [`REMOVE`]. Desde ABI 3.
    pub const MKDIR: u64 = 21;
    /// `rdi`: los bytes que la aplicación quiere tener desde
    /// [`super::HEAP_BASE`]; creciendo llegan a cero y encogiendo se devuelven.
    /// Devuelve esa dirección, o `error::FULL` si no hay tanta memoria. Desde
    /// ABI 4.
    pub const MEMORY: u64 = 22;
    /// Milisegundos desde el arranque, a saltos de 10. Desde ABI 5.
    pub const CLOCK: u64 = 23;
    /// Como [`INPUT_WAIT`] sin esperar: 0 si no hay evento. Desde ABI 5.
    pub const INPUT_POLL: u64 = 24;
    /// `rdi`: milisegundos que dormir. Desde ABI 5.
    pub const SLEEP: u64 = 25;
    /// El siguiente aviso de seguridad, como texto (búfer, tamaño); espera si
    /// no hay. Solo el monitor.
    pub const SEC_EVENT: u64 = 26;
    /// El siguiente intento contra un puerto cerrado (búfer de 16 bytes: origen,
    /// puerto y segundo); espera si no hay. Solo el detector.
    pub const SEC_PROBE: u64 = 27;
    /// Deja de atender a un origen (dirección, segundos). Solo el detector.
    pub const SEC_BLOCK: u64 = 28;
    /// Responde a la petición con `head` seguido de un archivo de la carpeta web
    /// (`head`, su tamaño, ruta acabada en cero). El kernel lo va leyendo según
    /// el cliente lo recibe. Devuelve el tamaño del archivo.
    pub const NET_FILE: u64 = 29;
    /// Devuelve [`super::VERSION`].
    pub const VERSION: u64 = 0;
    /// `rdi`: código de salida. No retorna.
    pub const EXIT: u64 = 1;
    /// `rdi`, `rsi`: texto y longitud.
    pub const LOG: u64 = 2;
    pub const YIELD: u64 = 3;
    /// `rdi`: proceso destino; `rsi`, `rdx`: mensaje y longitud.
    pub const SEND: u64 = 4;
    /// `rdi`: búfer de [`super::MESSAGE_BYTES`]. Bloquea hasta que haya un
    /// mensaje. Devuelve `emisor << 32 | longitud`.
    pub const RECEIVE: u64 = 5;
    /// `rdi`, `rsi`: búfer y capacidad. Bloquea hasta que llegue una petición
    /// al puerto 80 y devuelve su longitud. El primero que llama se queda la
    /// red.
    pub const NET_RECEIVE: u64 = 6;
    /// `rdi`, `rsi`: respuesta y longitud. La envía y cierra la conexión.
    pub const NET_REPLY: u64 = 7;
    /// `rdi`: búfer de cuatro `u32`: ancho, alto, puntos por fila y orden
    /// (0 = RGB, 1 = BGR). Devuelve la dirección de la pantalla, de 32 bits por
    /// punto. El primero que llama se queda pantalla y entrada.
    pub const DISPLAY_OPEN: u64 = 8;
    /// Bloquea hasta un evento de [`super::input`].
    pub const INPUT_WAIT: u64 = 9;
}

pub mod error {
    /// La llamada no está permitida a este proceso.
    pub const DENIED: u64 = u64::MAX - 9;
    pub const NOT_FOUND: u64 = u64::MAX - 10;
    pub const NO_INPUT: u64 = u64::MAX - 11;
    /// El disco falla o el volumen está dañado.
    pub const IO: u64 = u64::MAX - 12;
    pub const EXISTS: u64 = u64::MAX - 13;
    pub const NOT_EMPTY: u64 = u64::MAX - 14;
    /// El sistema de archivos del volumen no sabe hacerlo.
    pub const UNSUPPORTED: u64 = u64::MAX - 15;
    pub const NO_MODEL: u64 = u64::MAX - 8;
    pub const NO_SUCH_CALL: u64 = u64::MAX;
    pub const BAD_ADDRESS: u64 = u64::MAX - 1;
    pub const TOO_BIG: u64 = u64::MAX - 2;
    pub const NO_PROCESS: u64 = u64::MAX - 3;
    pub const FULL: u64 = u64::MAX - 4;
    /// Sin tarjeta, o la red es de otro proceso.
    pub const NO_NETWORK: u64 = u64::MAX - 5;
    /// No hay petición pendiente de respuesta.
    pub const NOT_CONNECTED: u64 = u64::MAX - 6;
    /// Sin pantalla, o es de otro proceso.
    pub const NO_DISPLAY: u64 = u64::MAX - 7;
}
