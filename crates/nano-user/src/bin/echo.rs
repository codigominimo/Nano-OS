//! Servidor: devuelve cada mensaje a quien lo envió y termina con "adios".
#![no_std]
#![no_main]

use nano_user::{MESSAGE_BYTES, log, program, receive, send};

program!(main);

fn main(_pid: u64) -> u64 {
    let mut buffer = [0; MESSAGE_BYTES];
    loop {
        let (from, length) = receive(&mut buffer);
        let message = &buffer[..length.min(MESSAGE_BYTES)];
        if message == b"adios" {
            log("me despido");
            return 0;
        }
        if send(from, message).is_err() {
            return 1;
        }
    }
}
