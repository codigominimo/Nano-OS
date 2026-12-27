//! Escritorio de una ventana. Sin memoria intermedia: [`Desktop::color`] dice el
//! color de cada punto y solo se repinta el rectángulo que cambia, así que no
//! parpadea ni necesita otra copia de la pantalla.
#![no_std]
#![forbid(unsafe_code)]

pub mod font;

use nano_abi::input::Event;

pub const BACKGROUND: u32 = 0x001E_4D6B;
pub const BAR: u32 = 0x0010_2A3B;
pub const TITLE: u32 = 0x002B_6CB0;
pub const BODY: u32 = 0x00EC_EFF4;
pub const INK: u32 = 0x001A_202C;
pub const PAPER: u32 = 0x00FF_FFFF;
pub const CLOSE: u32 = 0x00C5_3030;

pub const WINDOW_WIDTH: i32 = 400;
pub const WINDOW_HEIGHT: i32 = 200;
pub const TITLE_HEIGHT: i32 = 24;
const BAR_HEIGHT: i32 = 28;
const CURSOR_WIDTH: i32 = 10;
const CURSOR_HEIGHT: i32 = 16;
/// Caracteres por línea y líneas de texto.
const COLUMNS: usize = 32;
pub const TEXT_MAX: usize = 2 * COLUMNS;

pub const ESCAPE: u8 = 27;
pub const BACKSPACE: u8 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    pub fn union(self, other: Rect) -> Rect {
        if self.width == 0 {
            return other;
        }
        if other.width == 0 {
            return self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// La ventana se soltó en una posición nueva.
    Moved,
    Typed,
    Closed,
    Quit,
}

pub struct Desktop {
    pub width: i32,
    pub height: i32,
    pub cursor: (i32, i32),
    /// Esquina de la ventana; `None` si se cerró.
    pub window: Option<(i32, i32)>,
    /// Desplazamiento del cursor dentro de la ventana que se arrastra.
    grab: Option<(i32, i32)>,
    pressed: bool,
    text: [u8; TEXT_MAX],
    length: usize,
}

impl Desktop {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            cursor: (width / 2, height / 2),
            window: Some(((width - WINDOW_WIDTH) / 2, (height - WINDOW_HEIGHT) / 4)),
            grab: None,
            pressed: false,
            text: [0; TEXT_MAX],
            length: 0,
        }
    }

    pub fn text(&self) -> &[u8] {
        &self.text[..self.length]
    }

    fn window_rect(&self) -> Rect {
        self.window.map_or(Rect::default(), |(x, y)| Rect {
            x,
            y,
            width: WINDOW_WIDTH,
            height: WINDOW_HEIGHT,
        })
    }

    fn cursor_rect(&self) -> Rect {
        Rect {
            x: self.cursor.0,
            y: self.cursor.1,
            width: CURSOR_WIDTH,
            height: CURSOR_HEIGHT,
        }
    }

    /// Botón de cierre, relativo a la ventana.
    const CLOSE_BUTTON: Rect = Rect {
        x: WINDOW_WIDTH - 20,
        y: 4,
        width: 16,
        height: 16,
    };

    /// Aplica un evento y devuelve lo que hay que repintar.
    pub fn handle(&mut self, event: Event) -> (Rect, Action) {
        match event {
            Event::Key(ESCAPE) => (Rect::default(), Action::Quit),
            Event::Key(key) => self.key(key),
            Event::Mouse { dx, dy, buttons } => {
                let to = (self.cursor.0 + i32::from(dx), self.cursor.1 + i32::from(dy));
                self.mouse(to, buttons & 1 != 0)
            }
            Event::Pointer { x, y, buttons } => {
                let scale = |at: u16, size: i32| {
                    (i64::from(at.min(0x7FFF)) * i64::from(size - 1) / 0x7FFF) as i32
                };
                let to = (scale(x, self.width), scale(y, self.height));
                self.mouse(to, buttons & 1 != 0)
            }
        }
    }

    fn key(&mut self, key: u8) -> (Rect, Action) {
        let nothing = (Rect::default(), Action::None);
        if self.window.is_none() {
            return nothing;
        }
        if key == BACKSPACE && self.length > 0 {
            self.length -= 1;
        } else if (b' '..0x7F).contains(&key) && self.length < TEXT_MAX {
            self.text[self.length] = key;
            self.length += 1;
        } else {
            return nothing;
        }
        (self.window_rect(), Action::Typed)
    }

    fn mouse(&mut self, (x, y): (i32, i32), pressed: bool) -> (Rect, Action) {
        let mut dirty = self.cursor_rect();
        let mut action = Action::None;
        self.cursor = (x.clamp(0, self.width - 1), y.clamp(0, self.height - 1));
        let (cx, cy) = self.cursor;

        if pressed
            && !self.pressed
            && let Some((x, y)) = self.window
        {
            let (rx, ry) = (cx - x, cy - y);
            if Self::CLOSE_BUTTON.contains(rx, ry) {
                dirty = dirty.union(self.window_rect());
                self.window = None;
                action = Action::Closed;
            } else if (0..WINDOW_WIDTH).contains(&rx) && (0..TITLE_HEIGHT).contains(&ry) {
                self.grab = Some((rx, ry));
            }
        }
        if let Some((gx, gy)) = self.grab {
            let to = (cx - gx, cy - gy);
            if self.window != Some(to) {
                dirty = dirty.union(self.window_rect());
                self.window = Some(to);
                dirty = dirty.union(self.window_rect());
            }
            if !pressed {
                self.grab = None;
                action = Action::Moved;
            }
        }
        self.pressed = pressed;
        (dirty.union(self.cursor_rect()), action)
    }

    /// Color `0x00RRGGBB` del punto.
    pub fn color(&self, x: i32, y: i32) -> u32 {
        // Flecha: un triángulo con borde.
        let (cx, cy) = (x - self.cursor.0, y - self.cursor.1);
        if self.cursor_rect().contains(x, y) && cx <= cy * 2 / 3 {
            let edge = cx == 0 || cx == cy * 2 / 3 || cy == CURSOR_HEIGHT - 1;
            return if edge { INK } else { PAPER };
        }
        if let Some((wx, wy)) = self.window
            && self.window_rect().contains(x, y)
        {
            return self.window_color(x - wx, y - wy);
        }
        let bar = y - (self.height - BAR_HEIGHT);
        if bar >= 0 {
            let lit = font::lit(
                nano_abi::tr!(&b"NANO OS - ESC: EXIT"[..], b"NANO OS - ESC: SALIR"),
                x - 10,
                bar - 7,
                2,
            );
            return if lit { PAPER } else { BAR };
        }
        BACKGROUND
    }

    fn window_color(&self, x: i32, y: i32) -> u32 {
        let close = Self::CLOSE_BUTTON;
        if close.contains(x, y) {
            let (a, b) = (x - close.x, y - close.y);
            let cross = (3..13).contains(&a) && (a == b || a == 15 - b);
            return if cross { PAPER } else { CLOSE };
        }
        if y < TITLE_HEIGHT {
            let lit = font::lit(
                nano_abi::tr!(&b"WELCOME"[..], b"BIENVENIDO"),
                x - 8,
                y - 5,
                2,
            );
            return if lit { PAPER } else { TITLE };
        }
        if x == 0 || x == WINDOW_WIDTH - 1 || y == WINDOW_HEIGHT - 1 {
            return TITLE;
        }
        let (first, second) = self.text().split_at(self.length.min(COLUMNS));
        let lit = font::lit(
            nano_abi::tr!(&b"TYPE SOMETHING:"[..], b"ESCRIBE ALGO:"),
            x - 8,
            y - 40,
            2,
        ) || font::lit(first, x - 8, y - 72, 2)
            || font::lit(second, x - 8, y - 92, 2);
        if lit { INK } else { BODY }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse(d: &mut Desktop, dx: i16, dy: i16, buttons: u8) -> (Rect, Action) {
        d.handle(Event::Mouse { dx, dy, buttons })
    }

    /// Lleva el cursor a un punto sin botones.
    fn go(d: &mut Desktop, x: i32, y: i32) {
        let (cx, cy) = d.cursor;
        mouse(d, (x - cx) as i16, (y - cy) as i16, 0);
    }

    /// Aplica el evento y comprueba que nada cambia fuera de lo anunciado.
    fn check(d: &mut Desktop, event: Event) -> Action {
        let shot = |d: &Desktop| {
            let mut out = [0; 80 * 60];
            for (i, pixel) in out.iter_mut().enumerate() {
                *pixel = d.color((i % 80) as i32 * 8, (i / 80) as i32 * 8);
            }
            out
        };
        let before = shot(d);
        let (dirty, action) = d.handle(event);
        for (i, (a, b)) in before.iter().zip(shot(d)).enumerate() {
            let (x, y) = ((i % 80) as i32 * 8, (i / 80) as i32 * 8);
            assert!(*a == b || dirty.contains(x, y), "({x}, {y}) sin repintar");
        }
        action
    }

    #[test]
    fn types_and_erases() {
        let mut d = Desktop::new(640, 480);
        for key in *b"hola" {
            assert_eq!(check(&mut d, Event::Key(key)), Action::Typed);
        }
        assert_eq!(check(&mut d, Event::Key(BACKSPACE)), Action::Typed);
        assert_eq!(d.text(), b"hol");
        for _ in 0..TEXT_MAX + 5 {
            d.handle(Event::Key(b'a'));
        }
        assert_eq!(d.text().len(), TEXT_MAX);
    }

    #[test]
    fn drags_by_the_title_bar_and_closes() {
        let mut d = Desktop::new(640, 480);
        let (x, y) = d.window.unwrap();
        go(&mut d, x + 50, y + 10);
        mouse(&mut d, 0, 0, 1);
        let drag = Event::Mouse {
            dx: 30,
            dy: 40,
            buttons: 1,
        };
        assert_eq!(check(&mut d, drag), Action::None);
        assert_eq!(d.window, Some((x + 30, y + 40)));
        assert_eq!(mouse(&mut d, 0, 0, 0).1, Action::Moved);
        mouse(&mut d, 5, 5, 0);
        assert_eq!(d.window, Some((x + 30, y + 40)), "ya soltada");

        go(&mut d, x + 30 + WINDOW_WIDTH - 12, y + 40 + 12);
        let press = Event::Mouse {
            dx: 0,
            dy: 0,
            buttons: 1,
        };
        assert_eq!(check(&mut d, press), Action::Closed);
        assert_eq!(d.window, None);
        assert_eq!(d.handle(Event::Key(b'a')).1, Action::None);
        assert_eq!(d.handle(Event::Key(ESCAPE)).1, Action::Quit);
    }

    #[test]
    fn cursor_stays_on_screen() {
        let mut d = Desktop::new(640, 480);
        mouse(&mut d, i16::MIN, i16::MAX, 0);
        assert_eq!(d.cursor, (0, 479));
    }
}
