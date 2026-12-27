//! La aplicación mínima: saluda, repite sus argumentos y termina. `hello 3`
//! acaba con el código 3.
#![no_std]
#![no_main]

use nano_sdk::{ARGS_BYTES, args, println};

nano_sdk::entry!(main);

fn main() -> u64 {
    let mut buffer = [0; ARGS_BYTES];
    let args = args(&mut buffer);
    println!("Hello from Nano OS!");
    if !args.is_empty() {
        println!("args: {args}");
    }
    args.parse().unwrap_or(0)
}
