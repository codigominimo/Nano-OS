//! Escritorio: dibuja en la pantalla y atiende teclado y ratón.
#![no_std]
#![no_main]

use core::fmt::Write;
use nano_gui::{Action, Desktop, Rect};
use nano_user::{Line, Screen, display_open, input_wait, log, program, send};

program!(main);

fn draw(desktop: &Desktop, screen: &mut Screen, area: Rect) {
    let columns = area.x.max(0)..(area.x + area.width).min(desktop.width);
    for y in area.y.max(0)..(area.y + area.height).min(desktop.height) {
        for x in columns.clone() {
            screen.put(x as u32, y as u32, desktop.color(x, y));
        }
    }
}

fn main(_pid: u64) -> u64 {
    let Ok(mut screen) = display_open() else {
        log("sin pantalla");
        return 0;
    };
    let mut desktop = Desktop::new(screen.width as i32, screen.height as i32);
    let everything = Rect {
        x: 0,
        y: 0,
        width: desktop.width,
        height: desktop.height,
    };
    draw(&desktop, &mut screen, everything);
    let _ = send(1, b"escritorio abierto");
    log("escritorio listo");

    loop {
        let Ok(event) = input_wait() else {
            return 1;
        };
        let (dirty, action) = desktop.handle(event);
        draw(&desktop, &mut screen, dirty);
        let mut line = Line::default();
        let _ = match action {
            Action::None => continue,
            Action::Moved => {
                let (x, y) = desktop.window.unwrap_or_default();
                write!(line, "ventana movida {x} {y}")
            }
            Action::Typed => write!(
                line,
                "texto {}",
                core::str::from_utf8(desktop.text()).unwrap_or_default()
            ),
            Action::Closed => write!(line, "ventana cerrada"),
            Action::Quit => {
                log("escritorio cerrado");
                return 0;
            }
        };
        log(line.as_str());
    }
}
