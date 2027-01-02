//! UART 16550 en COM1, por sondeo.

use crate::cpu::{inb, outb};
use core::fmt;

const COM1: u16 = 0x3F8;
/// Límite de sondeo: una máquina sin UART no debe bloquear el arranque.
const SPIN_LIMIT: u32 = 100_000;

pub fn init() {
    outb(COM1 + 1, 0x00); // sin interrupciones
    outb(COM1 + 3, 0x80); // acceso al divisor
    outb(COM1, 0x01); // 115200 baudios
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x03); // 8N1
    outb(COM1 + 2, 0xC7); // FIFO
    outb(COM1 + 4, 0x03); // DTR + RTS
}

/// El siguiente byte recibido, si lo hay.
pub fn read() -> Option<u8> {
    let status = inb(COM1 + 5);
    // 0xFF: no hay UART.
    (status != 0xFF && status & 1 != 0).then(|| inb(COM1))
}

pub struct Serial;

impl Serial {
    fn byte(byte: u8) {
        for _ in 0..SPIN_LIMIT {
            if inb(COM1 + 5) & 0x20 != 0 {
                break;
            }
        }
        outb(COM1, byte);
    }
}

fn send(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            Serial::byte(b'\r');
        }
        Serial::byte(byte);
    }
    nano_kernel::system::log(text);
}

/// Los mensajes del kernel: en pantalla se filtran las líneas técnicas.
impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        send(text);
        crate::console::echo(text);
        Ok(())
    }
}

/// Lo que escriben el shell y los programas: se ve entero en pantalla.
pub struct Tty;

impl fmt::Write for Tty {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        send(text);
        crate::console::echo_all(text);
        Ok(())
    }
}
