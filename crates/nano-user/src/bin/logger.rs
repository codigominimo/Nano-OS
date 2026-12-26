//! Servicio compartido (proceso 1): escribe los mensajes que recibe.
#![no_std]
#![no_main]

use nano_user::{MESSAGE_BYTES, log, program, receive};

program!(main);

fn main(_pid: u64) -> u64 {
    let mut buffer = [0; MESSAGE_BYTES];
    loop {
        let (_, length) = receive(&mut buffer);
        let message = &buffer[..length.min(MESSAGE_BYTES)];
        log(core::str::from_utf8(message).unwrap_or("unreadable message"));
    }
}
