//! Escritorio: dibuja en la pantalla y atiende teclado y ratón.
#![no_std]
#![no_main]

use core::fmt::Write;
use nano_abi::OUTPUT_BYTES;
use nano_gui::{Action, Desktop, Rect, Window};
use nano_user::{Line, Screen, command, display_open, input_wait, log, program, send};

program!(main);

fn draw(desktop: &Desktop, screen: &mut Screen, area: Rect) {
    let columns = area.x.max(0)..(area.x + area.width).min(desktop.width);
    for y in area.y.max(0)..(area.y + area.height).min(desktop.height) {
        for x in columns.clone() {
            screen.put(x as u32, y as u32, desktop.color(x, y));
        }
    }
}

fn name(window: Window) -> &'static str {
    match window {
        Window::Terminal => "terminal",
        Window::Notes => "notes",
        Window::Info => "info",
    }
}

fn main(_pid: u64) -> u64 {
    let Ok(mut screen) = display_open() else {
        log("no screen");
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
    let _ = send(1, b"desktop opened");
    log("desktop ready");

    loop {
        let Ok(event) = input_wait() else {
            return 1;
        };
        let (dirty, action) = desktop.handle(event);
        draw(&desktop, &mut screen, dirty);
        let mut line = Line::default();
        let _ = match action {
            Action::None => continue,
            Action::Moved(window) => {
                let (x, y) = desktop.window(window).unwrap_or_default();
                write!(line, "window moved {x} {y}")
            }
            Action::Opened(window) => write!(line, "window opened {}", name(window)),
            Action::Typed => write!(
                line,
                "text {}",
                core::str::from_utf8(desktop.text()).unwrap_or_default()
            ),
            Action::Closed(_) => write!(line, "window closed"),
            Action::Command if desktop.command() != b"exit" => {
                let typed = desktop.command();
                let written = write!(
                    line,
                    "command {}",
                    core::str::from_utf8(typed).unwrap_or_default()
                );
                let mut output = [0; OUTPUT_BYTES];
                let dirty = match command(typed, &mut output) {
                    Ok(length) => desktop.output(&output[..length]),
                    Err(_) => desktop.output(b"not available"),
                };
                draw(&desktop, &mut screen, dirty);
                written
            }
            Action::Command | Action::Quit => {
                log("desktop closed");
                return 0;
            }
        };
        log(line.as_str());
    }
}
