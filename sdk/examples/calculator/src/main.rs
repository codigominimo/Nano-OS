//! Calculadora de enteros: `nano run nano.calculator 2 + 3`.
#![no_std]
#![no_main]

use nano_sdk::{ARGS_BYTES, println};

nano_sdk::entry!(main);

fn main() -> u64 {
    let mut buffer = [0; ARGS_BYTES];
    let mut words = nano_sdk::args(&mut buffer).split_whitespace();
    let (first, operation, second) = (words.next(), words.next(), words.next());
    let number = |word: Option<&str>| word.and_then(|w| w.parse::<i64>().ok());
    let (Some(a), Some(operation), Some(b), None) =
        (number(first), operation, number(second), words.next())
    else {
        println!("use: <number> + - x / <number>");
        return 2;
    };
    let result = match operation {
        "+" => a.checked_add(b),
        "-" => a.checked_sub(b),
        "x" | "*" => a.checked_mul(b),
        "/" => a.checked_div(b),
        _ => None,
    };
    match result {
        Some(value) => {
            println!("{value}");
            0
        }
        None => {
            println!("cannot compute that");
            1
        }
    }
}
