#![no_std]
#![no_main]

use nano_sdk::println;

nano_sdk::entry!(main);

fn main() -> u64 {
    // Todavía no hay ventanas para aplicaciones: ver README.md.
    println!("desktop applications are not available yet; running in the terminal");
    0
}
