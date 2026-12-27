#![no_std]
#![no_main]

use nano_sdk::{ARGS_BYTES, console, print, println};

nano_sdk::entry!(main);

/// Adivina el número. `nano run <id> 7` elige otra partida.
fn main() -> u64 {
    let mut arguments = [0; ARGS_BYTES];
    let game: u32 = nano_sdk::args(&mut arguments).trim().parse().unwrap_or(1);
    // Aún no hay reloj ni azar para las aplicaciones.
    let secret = game.wrapping_mul(2_654_435_761) % 100 + 1;
    let mut line = [0; 32];
    println!("guess a number from 1 to 100");
    for attempt in 1.. {
        // Entrada, lógica y dibujo: el bucle principal.
        print!("guess> ");
        let Ok(typed) = console::read_line(&mut line) else {
            return 1;
        };
        match typed.trim().parse::<u32>() {
            Ok(guess) if guess < secret => println!("higher"),
            Ok(guess) if guess > secret => println!("lower"),
            Ok(_) => {
                println!("found in {attempt} attempts");
                break;
            }
            Err(_) => println!("type a number"),
        }
    }
    0
}
