//! Hostil: no cede nunca la CPU.
#![no_std]
#![no_main]

use nano_user::program;

program!(main);

#[allow(clippy::empty_loop)]
fn main(_pid: u64) -> u64 {
    loop {
        core::hint::spin_loop();
    }
}
