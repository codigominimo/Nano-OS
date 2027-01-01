//! Controlador 8042: teclado y ratón por sondeo de puertos, sin interrupciones.
//! El teclado se prepara al arrancar; el ratón, cuando un programa abre la
//! pantalla.

use crate::cpu::{inb, outb, rdtsc};
use nano_kernel::input::{Decoder, Queue};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const OUTPUT_FULL: u8 = 1;
const INPUT_FULL: u8 = 2;
const FROM_MOUSE: u8 = 0x20;

/// Espera acotada: un controlador ausente no detiene el kernel.
fn wait(mut ready: impl FnMut() -> bool) -> bool {
    let start = rdtsc();
    while !ready() {
        if rdtsc() - start > 100_000_000 {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn send(port: u16, value: u8) -> bool {
    let free = wait(|| inb(STATUS) & INPUT_FULL == 0);
    if free {
        outb(port, value);
    }
    free
}

fn receive() -> Option<u8> {
    wait(|| inb(STATUS) & OUTPUT_FULL != 0).then(|| inb(DATA))
}

fn drain() {
    for _ in 0..32 {
        if inb(STATUS) & OUTPUT_FULL == 0 {
            break;
        }
        inb(DATA);
    }
}

/// Activa el teclado sin depender de cómo lo dejó el firmware: puerto
/// habilitado, sin interrupciones, códigos del juego 1 y enviando teclas.
/// `false` si no hay controlador o el teclado no responde.
pub fn init_keyboard() -> bool {
    // Un puerto sin controlador lee todo unos.
    if inb(STATUS) == 0xFF {
        return false;
    }
    drain();
    send(STATUS, 0xAE);
    send(STATUS, 0x20);
    let Some(config) = receive() else {
        return false;
    };
    send(STATUS, 0x60);
    // Traducción activa; reloj del teclado en marcha e interrupciones no.
    send(DATA, (config | 0x40) & !0x13);
    send(DATA, 0xF4);
    let ack = receive();
    drain();
    ack == Some(0xFA)
}

/// Activa el ratón. `false` si no responde.
pub fn init() -> bool {
    drain();
    // Puerto auxiliar; configuración sin interrupciones, con el ratón habilitado.
    send(STATUS, 0xA8);
    send(STATUS, 0x20);
    let Some(config) = receive() else {
        return false;
    };
    send(STATUS, 0x60);
    send(DATA, config & !0x23);
    // Al ratón: empezar a informar.
    send(STATUS, 0xD4);
    send(DATA, 0xF4);
    let ack = receive();
    ack == Some(0xFA)
}

/// Con `absolute`, los paquetes de ratón son solo el aviso del de VMware.
pub fn poll(decoder: &mut Decoder, queue: &mut Queue, absolute: bool) {
    for _ in 0..64 {
        let status = inb(STATUS);
        if status & OUTPUT_FULL == 0 {
            break;
        }
        let byte = inb(DATA);
        let event = if status & FROM_MOUSE != 0 {
            decoder.mouse(byte)
        } else {
            decoder.keyboard(byte)
        };
        if let Some(event) = event
            && !(absolute && status & FROM_MOUSE != 0)
        {
            queue.push(event);
        }
        while let Some(event) = decoder.more() {
            queue.push(event);
        }
    }
}
