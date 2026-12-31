//! Biblioteca mínima de los programas de usuario: llamadas al sistema.
#![no_std]

#[cfg(target_arch = "x86_64")]
#[path = "../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

use core::arch::asm;
pub use nano_abi::{MESSAGE_BYTES, REQUEST_BYTES, call, error};

/// Define el punto de entrada: `program!(main)` con `fn main(pid: u64) -> u64`.
#[cfg(target_arch = "x86_64")]
#[macro_export]
macro_rules! program {
    ($main:ident) => {
        #[unsafe(no_mangle)]
        extern "win64" fn _start(pid: u64) -> ! {
            $crate::exit($main(pid))
        }
    };
}

/// Define el punto de entrada: `program!(main)` con `fn main(pid: u64) -> u64`.
#[cfg(not(target_arch = "x86_64"))]
#[macro_export]
macro_rules! program {
    ($main:ident) => {
        #[unsafe(no_mangle)]
        extern "C" fn _start(pid: u64) -> ! {
            $crate::exit($main(pid))
        }
    };
}

/// # Safety
/// Los punteros que se pasen deben ser válidos para la llamada.
pub unsafe fn syscall(number: u64, first: u64, second: u64, third: u64) -> u64 {
    let result;
    // SAFETY: el kernel conserva todos los registros salvo el del resultado.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        asm!(
            "int 0x30",
            inlateout("rax") number => result,
            in("rdi") first,
            in("rsi") second,
            in("rdx") third,
        );
        #[cfg(target_arch = "aarch64")]
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") first => result,
            in("x1") second,
            in("x2") third,
        );
        #[cfg(target_arch = "riscv64")]
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") first => result,
            in("a1") second,
            in("a2") third,
        );
    }
    result
}
pub fn exit(code: u64) -> ! {
    // SAFETY: sin punteros; no retorna.
    unsafe { syscall(call::EXIT, code, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

pub fn log(text: &str) {
    // SAFETY: el texto es válido durante la llamada.
    unsafe { syscall(call::LOG, text.as_ptr() as u64, text.len() as u64, 0) };
}

pub fn yield_now() {
    // SAFETY: sin punteros.
    unsafe { syscall(call::YIELD, 0, 0, 0) };
}

pub fn send(to: u64, message: &[u8]) -> Result<(), u64> {
    let (pointer, length) = (message.as_ptr() as u64, message.len() as u64);
    // SAFETY: el mensaje es válido durante la llamada.
    match unsafe { syscall(call::SEND, to, pointer, length) } {
        0 => Ok(()),
        error => Err(error),
    }
}

/// Espera un mensaje: emisor y longitud.
pub fn receive(buffer: &mut [u8; MESSAGE_BYTES]) -> (u64, usize) {
    // SAFETY: el búfer admite el mensaje más largo.
    let result = unsafe { syscall(call::RECEIVE, buffer.as_mut_ptr() as u64, 0, 0) };
    (result >> 32, result as u32 as usize)
}

/// Espera el siguiente aviso de seguridad. `None` si este sistema no los da.
pub fn security_event(buffer: &mut [u8]) -> Option<usize> {
    let (pointer, length) = (buffer.as_mut_ptr() as u64, buffer.len() as u64);
    // SAFETY: el kernel escribe como mucho `length` bytes en el búfer.
    let result = unsafe { syscall(call::SEC_EVENT, pointer, length, 0) };
    (result <= length).then_some(result as usize)
}

/// Espera el siguiente intento contra un puerto cerrado: origen, puerto y
/// segundo. `None` si este sistema no los da.
pub fn security_probe() -> Option<(u32, u16, u64)> {
    let mut probe = [0_u8; 16];
    // SAFETY: el kernel escribe como mucho los 16 bytes del búfer.
    let result = unsafe { syscall(call::SEC_PROBE, probe.as_mut_ptr() as u64, 16, 0) };
    let source = u32::from_le_bytes(*probe.first_chunk()?);
    let port = u16::from_le_bytes(*probe[4..].first_chunk()?);
    let at = u64::from_le_bytes(*probe[8..].first_chunk()?);
    (result == 16).then_some((source, port, at))
}

/// Pide que no se atienda a `source` durante `seconds`.
pub fn block_source(source: u32, seconds: u64) -> bool {
    // SAFETY: solo pasa números.
    unsafe { syscall(call::SEC_BLOCK, u64::from(source), seconds, 0) == 0 }
}

/// Responde con `head` y el archivo `path` (acabado en cero) de la carpeta web.
/// Falso si no existe o este sistema no sirve archivos.
pub fn net_file(head: &[u8], path: &[u8]) -> bool {
    let (head, length) = (head.as_ptr() as u64, head.len() as u64);
    // SAFETY: el kernel solo lee `head` y la ruta hasta su cero.
    let result = unsafe { syscall(call::NET_FILE, head, length, path.as_ptr() as u64) };
    // Los errores son los números más altos.
    result < u64::MAX - 32
}

/// Espera una petición de red. `Err` si no hay red.
pub fn net_receive(buffer: &mut [u8]) -> Result<usize, u64> {
    let (pointer, length) = (buffer.as_mut_ptr() as u64, buffer.len() as u64);
    // SAFETY: el búfer es escribible y de esa longitud.
    match unsafe { syscall(call::NET_RECEIVE, pointer, length, 0) } {
        n if n <= length => Ok(n as usize),
        error => Err(error),
    }
}

/// Responde y cierra la conexión.
pub fn net_reply(response: &[u8]) -> Result<(), u64> {
    let (pointer, length) = (response.as_ptr() as u64, response.len() as u64);
    // SAFETY: la respuesta es válida durante la llamada.
    match unsafe { syscall(call::NET_REPLY, pointer, length, 0) } {
        0 => Ok(()),
        error => Err(error),
    }
}

/// Pantalla abierta, de 32 bits por punto.
pub struct Screen {
    base: *mut u32,
    pub width: u32,
    pub height: u32,
    stride: u32,
    bgr: bool,
}

impl Screen {
    /// `color` es `0x00RRGGBB`. Fuera de la pantalla no hace nada.
    pub fn put(&mut self, x: u32, y: u32, color: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let color = if self.bgr {
            color
        } else {
            color.swap_bytes() >> 8
        };
        let index = y as usize * self.stride as usize + x as usize;
        // SAFETY: el kernel mapeó `stride * height` puntos desde `base`.
        unsafe { core::ptr::write_volatile(self.base.add(index), color) };
    }
}

pub fn display_open() -> Result<Screen, u64> {
    let mut info = [0_u32; 4];
    // SAFETY: `info` es escribible y mide 16 bytes.
    let base = unsafe { syscall(call::DISPLAY_OPEN, info.as_mut_ptr() as u64, 0, 0) };
    if base != nano_abi::DISPLAY_BASE {
        return Err(base);
    }
    let [width, height, stride, order] = info;
    Ok(Screen {
        base: base as *mut u32,
        width,
        height,
        stride,
        bgr: order == 1,
    })
}

/// Espera el siguiente evento de teclado o ratón.
pub fn input_wait() -> Result<nano_abi::input::Event, u64> {
    // SAFETY: sin punteros.
    let value = unsafe { syscall(call::INPUT_WAIT, 0, 0, 0) };
    nano_abi::input::unpack(value).ok_or(value)
}

/// Ejecuta una orden de la consola y deja en `output` lo que responde.
pub fn command(line: &[u8], output: &mut [u8; nano_abi::OUTPUT_BYTES]) -> Result<usize, u64> {
    // SAFETY: `line` es legible y `output` mide lo que pide la llamada.
    let value = unsafe {
        syscall(
            call::COMMAND,
            line.as_ptr() as u64,
            line.len() as u64,
            output.as_mut_ptr() as u64,
        )
    };
    usize::try_from(value)
        .ok()
        .filter(|&length| length <= output.len())
        .ok_or(value)
}

/// El modelo que trae el medio de arranque.
pub fn model_open() -> Result<&'static [u8], u64> {
    let mut length = 0_u64;
    // SAFETY: `length` es escribible y mide 8 bytes.
    let base = unsafe { syscall(call::MODEL_OPEN, (&raw mut length) as u64, 0, 0) };
    if base != nano_abi::MODEL_BASE {
        return Err(base);
    }
    // SAFETY: el kernel mapeó `length` bytes de solo lectura mientras viva el
    // proceso.
    Ok(unsafe { core::slice::from_raw_parts(base as *const u8, length as usize) })
}

/// Línea de registro que se compone con `write!`; lo que no cabe se descarta.
pub struct Line {
    text: [u8; 128],
    length: usize,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            text: [0; 128],
            length: 0,
        }
    }
}

impl Line {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..self.length]).unwrap_or_default()
    }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for (out, byte) in self.text[self.length..].iter_mut().zip(s.bytes()) {
            *out = byte;
            self.length += 1;
        }
        Ok(())
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(101)
}
