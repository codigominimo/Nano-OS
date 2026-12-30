//! security-monitor: pasa al registro del sistema cada aviso de seguridad.
#![no_std]
#![no_main]

use nano_user::{log, program, security_event};

program!(main);

fn main(_pid: u64) -> u64 {
    let mut buffer = [0; 128];
    log("security monitor ready");
    while let Some(length) = security_event(&mut buffer) {
        log(core::str::from_utf8(&buffer[..length]).unwrap_or("unreadable event"));
    }
    0
}
