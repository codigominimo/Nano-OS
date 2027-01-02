//! Escritorio con lanzador y tres ventanas: notas, terminal e información. Sin memoria intermedia: [`Desktop::color`] dice el
//! color de cada punto y solo se repinta el rectángulo que cambia, así que no
//! parpadea ni necesita otra copia de la pantalla.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot_filter;
mod console_font;
pub mod font;
pub mod term;

use nano_abi::{LINE_BYTES, input::Event};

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
/// Caracteres por línea en una ventana.
const COLUMNS: usize = 32;
/// Caracteres de las notas.
pub const TEXT_MAX: usize = 2 * COLUMNS;
/// Líneas del terminal sobre la que se está escribiendo.
const ROWS: usize = 8;
/// Caracteres de una orden que caben en la fila del `> `; el resto sigue debajo.
const FIRST: usize = COLUMNS - 2;
const BUTTON_WIDTH: i32 = 100;
const BUTTON_STEP: i32 = 110;

pub const ESCAPE: u8 = 27;
pub const BACKSPACE: u8 = 8;

/// Las ventanas, en el orden de sus botones en la barra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Terminal,
    Notes,
    Info,
}

impl Window {
    pub const ALL: [Window; 3] = [Window::Terminal, Window::Notes, Window::Info];

    fn title(self) -> &'static [u8] {
        match self {
            Window::Terminal => b"TERMINAL",
            Window::Notes => nano_abi::tr!(&b"NOTES"[..], b"NOTAS"),
            Window::Info => b"INFO",
        }
    }
}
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
    Moved(Window),
    Opened(Window),
    Closed(Window),
    /// Se escribió en las notas.
    Typed,
    /// El terminal tiene una orden en [`Desktop::command`]; su respuesta se
    /// entrega con [`Desktop::output`].
    Command,
    Quit,
}

#[derive(Clone, Copy)]
struct Line {
    text: [u8; COLUMNS],
    length: usize,
}

const EMPTY: Line = Line {
    text: [0; COLUMNS],
    length: 0,
};

impl Line {
    fn bytes(&self) -> &[u8] {
        &self.text[..self.length]
    }

    fn push(&mut self, byte: u8) {
        if self.length < COLUMNS {
            self.text[self.length] = byte;
            self.length += 1;
        }
    }
}

/// Una orden entera.
#[derive(Clone, Copy)]
struct Input {
    text: [u8; LINE_BYTES],
    length: usize,
}

const NOTHING: Input = Input {
    text: [0; LINE_BYTES],
    length: 0,
};

impl Input {
    fn bytes(&self) -> &[u8] {
        &self.text[..self.length]
    }

    /// Las filas que ocupa en el terminal.
    fn rows(&self) -> usize {
        1 + self.length.saturating_sub(FIRST).div_ceil(COLUMNS)
    }

    fn row(&self, index: usize) -> &[u8] {
        let (from, width) = match index {
            0 => (0, FIRST),
            n => (FIRST + (n - 1) * COLUMNS, COLUMNS),
        };
        let rest = self.bytes().get(from..).unwrap_or_default();
        &rest[..rest.len().min(width)]
    }
}

pub struct Desktop {
    pub width: i32,
    pub height: i32,
    pub cursor: (i32, i32),
    /// Esquina de cada ventana abierta, por su posición en [`Window::ALL`].
    windows: [Option<(i32, i32)>; 3],
    /// De abajo arriba.
    order: [Window; 3],
    /// Desplazamiento del cursor dentro de la ventana que se arrastra.
    grab: Option<(i32, i32)>,
    pressed: bool,
    text: [u8; TEXT_MAX],
    length: usize,
    /// Lo escrito en el terminal y la orden enviada.
    input: Input,
    sent: Input,
    lines: [Line; ROWS],
    used: usize,
}

impl Desktop {
    pub fn new(width: i32, height: i32) -> Self {
        let mut desktop = Self {
            width,
            height,
            cursor: (width / 2, height / 2),
            windows: [None; 3],
            order: [Window::Info, Window::Terminal, Window::Notes],
            grab: None,
            pressed: false,
            text: [0; TEXT_MAX],
            length: 0,
            input: NOTHING,
            sent: NOTHING,
            lines: [EMPTY; ROWS],
            used: 0,
        };
        desktop.windows[Window::Notes as usize] = Some(desktop.place(Window::Notes));
        desktop
    }

    /// Dónde se abre una ventana: escalonadas, para que se vean.
    fn place(&self, window: Window) -> (i32, i32) {
        let step = match window {
            Window::Notes => 0,
            Window::Terminal => 30,
            Window::Info => 60,
        };
        let x = (self.width - WINDOW_WIDTH) / 2;
        let y = (self.height - WINDOW_HEIGHT) / 4;
        (x + step, y + 2 * step)
    }

    pub fn window(&self, window: Window) -> Option<(i32, i32)> {
        self.windows[window as usize]
    }

    /// Las notas.
    pub fn text(&self) -> &[u8] {
        &self.text[..self.length]
    }

    /// La última orden del terminal.
    pub fn command(&self) -> &[u8] {
        self.sent.bytes()
    }

    /// Añade al terminal la respuesta a una orden y devuelve qué repintar.
    pub fn output(&mut self, text: &[u8]) -> Rect {
        let mut line = EMPTY;
        for &byte in text {
            if byte == b'\n' {
                self.scroll(line);
                line = EMPTY;
                continue;
            }
            if line.length == COLUMNS {
                self.scroll(line);
                line = EMPTY;
            }
            line.push(byte);
        }
        if line.length > 0 {
            self.scroll(line);
        }
        self.rect(Window::Terminal)
    }

    fn scroll(&mut self, line: Line) {
        if self.used == ROWS {
            self.lines.copy_within(1.., 0);
            self.used -= 1;
        }
        self.lines[self.used] = line;
        self.used += 1;
    }

    /// El centro del botón que abre `window`.
    pub fn launcher(&self, window: Window) -> (i32, i32) {
        let x = 10 + window as i32 * BUTTON_STEP + BUTTON_WIDTH / 2;
        (x, self.height - BAR_HEIGHT / 2)
    }

    /// El botón de cierre de `window`, si está abierta.
    pub fn close_button(&self, window: Window) -> Option<(i32, i32)> {
        let close = Self::CLOSE_BUTTON;
        self.window(window).map(|(x, y)| {
            (
                x + close.x + close.width / 2,
                y + close.y + close.height / 2,
            )
        })
    }

    fn rect(&self, window: Window) -> Rect {
        self.window(window).map_or(Rect::default(), |(x, y)| Rect {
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

    /// La ventana abierta que está encima: recibe el teclado.
    fn top(&self) -> Option<Window> {
        self.order
            .into_iter()
            .rev()
            .find(|&w| self.window(w).is_some())
    }

    fn raise(&mut self, window: Window) {
        if let Some(at) = self.order.iter().position(|&w| w == window) {
            self.order[at..].rotate_left(1);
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
        let printable = (b' '..0x7F).contains(&key);
        match self.top() {
            Some(Window::Notes) => {
                if key == BACKSPACE && self.length > 0 {
                    self.length -= 1;
                } else if printable && self.length < TEXT_MAX {
                    self.text[self.length] = key;
                    self.length += 1;
                } else {
                    return nothing;
                }
                (self.rect(Window::Notes), Action::Typed)
            }
            Some(Window::Terminal) => {
                let mut action = Action::None;
                if key == BACKSPACE && self.input.length > 0 {
                    self.input.length -= 1;
                } else if printable && self.input.length < LINE_BYTES {
                    self.input.text[self.input.length] = key;
                    self.input.length += 1;
                } else if key == b'\n' || key == b'\r' {
                    for index in 0..self.input.rows() {
                        let mut echoed = EMPTY;
                        let prompt: &[u8] = if index == 0 { b"> " } else { b"" };
                        for &byte in prompt.iter().chain(self.input.row(index)) {
                            echoed.push(byte);
                        }
                        self.scroll(echoed);
                    }
                    self.sent = core::mem::replace(&mut self.input, NOTHING);
                    if !self.sent.bytes().is_empty() {
                        action = Action::Command;
                    }
                } else {
                    return nothing;
                }
                (self.rect(Window::Terminal), action)
            }
            _ => nothing,
        }
    }

    /// El botón del ratón recién pulsado donde está el cursor.
    fn press(&mut self) -> (Rect, Action) {
        let nothing = (Rect::default(), Action::None);
        let (cx, cy) = self.cursor;
        let under = self
            .order
            .into_iter()
            .rev()
            .find(|&w| self.rect(w).contains(cx, cy));
        let Some(window) = under else {
            if cy < self.height - BAR_HEIGHT {
                return nothing;
            }
            let found = Window::ALL
                .into_iter()
                .find(|&w| (cx - self.launcher(w).0).abs() < BUTTON_WIDTH / 2);
            let Some(window) = found else {
                return nothing;
            };
            if self.window(window).is_none() {
                self.windows[window as usize] = Some(self.place(window));
            }
            self.raise(window);
            return (self.rect(window), Action::Opened(window));
        };
        let at = self.rect(window);
        let (rx, ry) = (cx - at.x, cy - at.y);
        if Self::CLOSE_BUTTON.contains(rx, ry) {
            self.windows[window as usize] = None;
            return (at, Action::Closed(window));
        }
        self.raise(window);
        if ry < TITLE_HEIGHT {
            self.grab = Some((rx, ry));
        }
        (at, Action::None)
    }

    fn mouse(&mut self, (x, y): (i32, i32), pressed: bool) -> (Rect, Action) {
        let mut dirty = self.cursor_rect();
        let mut action = Action::None;
        self.cursor = (x.clamp(0, self.width - 1), y.clamp(0, self.height - 1));
        let (cx, cy) = self.cursor;

        if pressed && !self.pressed {
            let (area, done) = self.press();
            dirty = dirty.union(area);
            action = done;
        }
        if let Some((gx, gy)) = self.grab
            && let Some(window) = self.top()
        {
            let to = (cx - gx, cy - gy);
            if self.window(window) != Some(to) {
                dirty = dirty.union(self.rect(window));
                self.windows[window as usize] = Some(to);
                dirty = dirty.union(self.rect(window));
            }
            if !pressed {
                self.grab = None;
                action = Action::Moved(window);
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
        for window in self.order.into_iter().rev() {
            let at = self.rect(window);
            if at.contains(x, y) {
                return self.window_color(window, x - at.x, y - at.y);
            }
        }
        let bar = y - (self.height - BAR_HEIGHT);
        if bar >= 0 {
            return self.bar_color(x, bar);
        }
        BACKGROUND
    }

    fn bar_color(&self, x: i32, y: i32) -> u32 {
        for window in Window::ALL {
            let left = 10 + window as i32 * BUTTON_STEP;
            if (left..left + BUTTON_WIDTH).contains(&x) && (2..BAR_HEIGHT - 2).contains(&y) {
                let lit = font::lit(window.title(), x - left - 3, y - 6);
                return if lit { PAPER } else { TITLE };
            }
        }
        let label = nano_abi::tr!(&b"ESC: EXIT"[..], b"ESC: SALIR");
        let lit = font::lit(label, x - (self.width - 130), y - 6);
        if lit { PAPER } else { BAR }
    }

    fn window_color(&self, window: Window, x: i32, y: i32) -> u32 {
        let close = Self::CLOSE_BUTTON;
        if close.contains(x, y) {
            let (a, b) = (x - close.x, y - close.y);
            let cross = (3..13).contains(&a) && (a == b || a == 15 - b);
            return if cross { PAPER } else { CLOSE };
        }
        if y < TITLE_HEIGHT {
            let lit = font::lit(window.title(), x - 8, y - 4);
            return if lit { PAPER } else { TITLE };
        }
        if x == 0 || x == WINDOW_WIDTH - 1 || y == WINDOW_HEIGHT - 1 {
            return TITLE;
        }
        let row = |text: &[u8], top: i32| font::lit(text, x - 8, y - top);
        let lit = match window {
            Window::Notes => {
                let (first, second) = self.text().split_at(self.length.min(COLUMNS));
                let prompt = nano_abi::tr!(&b"TYPE SOMETHING:"[..], b"ESCRIBE ALGO:");
                row(prompt, 40) || row(first, 72) || row(second, 92)
            }
            Window::Terminal => {
                // Las líneas y, debajo, la que se escribe.
                let at = (y - 30).div_euclid(18);
                let top = 30 + at * 18;
                // Una orden larga empuja hacia arriba lo anterior.
                let skip = (self.used + self.input.rows()).saturating_sub(ROWS + 1);
                match usize::try_from(at) {
                    Ok(at) if at <= ROWS => match (skip + at).checked_sub(self.used) {
                        None => row(self.lines[skip + at].bytes(), top),
                        Some(0) => row(b">", top) || font::lit(self.input.row(0), x - 24, y - top),
                        Some(n) if n < self.input.rows() => row(self.input.row(n), top),
                        Some(_) => false,
                    },
                    _ => false,
                }
            }
            Window::Info => {
                let mut size = EMPTY;
                let label = nano_abi::tr!(&b"SCREEN "[..], b"PANTALLA ");
                label.iter().for_each(|&b| size.push(b));
                number(&mut size, self.width);
                size.push(b'x');
                number(&mut size, self.height);
                row(
                    concat!("NANO OS ", env!("CARGO_PKG_VERSION")).as_bytes(),
                    40,
                ) || row(size.bytes(), 72)
            }
        };
        if lit { INK } else { BODY }
    }
}

fn number(line: &mut Line, value: i32) {
    if value >= 10 {
        number(line, value / 10);
    }
    line.push(b'0' + (value % 10) as u8);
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

    fn click(d: &mut Desktop, (x, y): (i32, i32)) -> Action {
        go(d, x, y);
        let press = Event::Mouse {
            dx: 0,
            dy: 0,
            buttons: 1,
        };
        let action = check(d, press);
        mouse(d, 0, 0, 0);
        action
    }

    #[test]
    fn drags_by_the_title_bar_and_closes() {
        let mut d = Desktop::new(640, 480);
        let (x, y) = d.window(Window::Notes).unwrap();
        go(&mut d, x + 50, y + 10);
        mouse(&mut d, 0, 0, 1);
        let drag = Event::Mouse {
            dx: 30,
            dy: 40,
            buttons: 1,
        };
        assert_eq!(check(&mut d, drag), Action::None);
        assert_eq!(d.window(Window::Notes), Some((x + 30, y + 40)));
        assert_eq!(mouse(&mut d, 0, 0, 0).1, Action::Moved(Window::Notes));
        mouse(&mut d, 5, 5, 0);
        assert_eq!(
            d.window(Window::Notes),
            Some((x + 30, y + 40)),
            "ya soltada"
        );

        let close = d.close_button(Window::Notes).unwrap();
        assert_eq!(click(&mut d, close), Action::Closed(Window::Notes));
        assert_eq!(d.window(Window::Notes), None);
        assert_eq!(d.handle(Event::Key(b'a')).1, Action::None);
        assert_eq!(d.handle(Event::Key(ESCAPE)).1, Action::Quit);
    }

    #[test]
    fn launcher_opens_and_the_top_window_types() {
        let mut d = Desktop::new(640, 480);
        for window in Window::ALL {
            let button = d.launcher(window);
            assert_eq!(click(&mut d, button), Action::Opened(window));
        }
        let button = d.launcher(Window::Terminal);
        click(&mut d, button);
        for key in *b"help" {
            check(&mut d, Event::Key(key));
        }
        assert_eq!(check(&mut d, Event::Key(b'\n')), Action::Command);
        assert_eq!(d.command(), b"help");
        // Una orden larga llega entera y ocupa varias filas.
        let (x, y) = d.window(Window::Terminal).unwrap();
        for _ in 0..400 {
            d.handle(Event::Key(b'a'));
        }
        assert!((0..WINDOW_WIDTH).any(|dx| d.color(x + dx, y + 30 + 8 * 18 + 8) == INK));
        d.handle(Event::Key(b'\n'));
        assert_eq!(d.command(), &[b'a'; 400]);
        assert_eq!(d.text(), b"", "las notas no reciben lo del terminal");
        for line in 0..2 * ROWS {
            d.output(&[b'a' + line as u8, b'\n']);
        }
        assert_eq!((d.used, d.lines[ROWS - 1].bytes()), (ROWS, &b"p"[..]));

        // Lo que asoma de las notas, al pulsarlo, pasa delante.
        let (x, y) = d.window(Window::Notes).unwrap();
        click(&mut d, (x + 5, y + 100));
        assert_eq!(d.handle(Event::Key(b'n')).1, Action::Typed);
        assert_eq!(d.text(), b"n");
    }
    #[test]
    fn cursor_stays_on_screen() {
        let mut d = Desktop::new(640, 480);
        mouse(&mut d, i16::MIN, i16::MAX, 0);
        assert_eq!(d.cursor, (0, 479));
    }
}
