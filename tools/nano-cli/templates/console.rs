#![no_std]
#![no_main]

use nano_sdk::{ARGS_BYTES, console, print, println};

nano_sdk::entry!(main);

/// El valor devuelto es el código de salida.
fn main() -> u64 {
    let mut arguments = [0; ARGS_BYTES];
    let mut line = [0; 128];
    let mut name = nano_sdk::args(&mut arguments).trim();
    if name.is_empty() {
        print!("name> ");
        name = match console::read_line(&mut line) {
            Ok(typed) => typed.trim(),
            Err(_) => "",
        };
    }
    if name.is_empty() {
        println!("no name given");
        return 1;
    }
    println!("hello, {name}");
    0
}
