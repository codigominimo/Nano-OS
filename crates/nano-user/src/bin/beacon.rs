//! Avisa al registro (proceso 1) de que el sistema ha arrancado.
#![no_std]
#![no_main]

use nano_user::{program, send};

program!(main);

fn main(_pid: u64) -> u64 {
    u64::from(send(1, b"heartbeat").is_err())
}
