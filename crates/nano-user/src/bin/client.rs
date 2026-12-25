//! Cliente del servidor de eco (proceso 1). Comprueba además que su memoria es
//! privada: `echo` y él se cargan en las mismas direcciones.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};
use nano_user::{MESSAGE_BYTES, log, program, receive, send, yield_now};

static MINE: AtomicU64 = AtomicU64::new(0);

program!(main);

fn main(pid: u64) -> u64 {
    MINE.store(pid, Ordering::SeqCst);
    let mut buffer = [0; MESSAGE_BYTES];
    for round in [b"hola uno", b"hola dos"] {
        if send(1, round).is_err() {
            return 1;
        }
        let (from, length) = receive(&mut buffer);
        if from != 1 || &buffer[..length.min(MESSAGE_BYTES)] != round {
            return 2;
        }
        yield_now();
    }
    if MINE.load(Ordering::SeqCst) != pid {
        return 3;
    }
    log("eco correcto");
    if send(1, b"adios").is_err() {
        return 4;
    }
    0
}
