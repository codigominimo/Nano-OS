//! Un cuadrado que se mueve con las flechas o con WASD; `q` sale.
#![no_std]
#![no_main]

use nano_sdk::input::{self, Event, key};
use nano_sdk::{display, println, time};

nano_sdk::entry!(main);

const SIDE: usize = 64;
const BACKGROUND: u32 = 0x10_2030;
const SQUARE: u32 = 0xFF_8000;

fn main() -> u64 {
    let mut screen = match display::open() {
        Ok(screen) => screen,
        Err(error) => {
            println!("{error}");
            return 1;
        }
    };
    let start = time::millis();
    time::sleep(200);
    let slept = time::millis() - start >= 200;
    let idle = input::poll().is_none();
    let (mut x, mut y) = (screen.width / 2, screen.height / 2);
    screen.clear(BACKGROUND);
    screen.fill(x, y, SIDE, SIDE, SQUARE);
    println!("square {x} {y} slept={slept} idle={idle}");
    loop {
        let Some(Event::Key(pressed)) = input::wait() else {
            continue;
        };
        let (old_x, old_y) = (x, y);
        match pressed {
            key::LEFT | b'a' => x = x.saturating_sub(SIDE),
            key::RIGHT | b'd' => x = (x + SIDE).min(screen.width - SIDE),
            key::UP | b'w' => y = y.saturating_sub(SIDE),
            key::DOWN | b's' => y = (y + SIDE).min(screen.height - SIDE),
            b'q' => return 0,
            _ => continue,
        }
        screen.fill(old_x, old_y, SIDE, SIDE, BACKGROUND);
        screen.fill(x, y, SIDE, SIDE, SQUARE);
        println!("square {x} {y}");
    }
}
