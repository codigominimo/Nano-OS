//! Texto en pantalla para las consolas: sin desplazamiento, al llenarse se
//! empieza otra. Los colores son grises azulados: no importa el orden RGB/BGR.

use crate::console_font as font;

const CELL_X: u32 = font::WIDTH;
const CELL_Y: u32 = font::HEIGHT;

/// Aumento entero de la letra: a 1366x768 y 1920x1080, ninguno, como la consola
/// de Linux; en pantallas muy densas, al doble o más.
fn scale_for(width: u32, height: u32) -> u32 {
    (width / 1280).min(height / 720).clamp(1, 4)
}
const INK: u32 = 0x00EC_EFF4;
const PAPER: u32 = 0x0010_2A3B;

/// Cómo se pinta un punto de la pantalla: columna, fila y color.
pub type Paint<'a> = &'a mut dyn FnMut(u32, u32, u32);

pub struct Term {
    width: u32,
    height: u32,
    column: u32,
    row: u32,
    scale: u32,
    /// Signos leídos de una secuencia `ESC [` a medias.
    escape: u8,
    /// Sus dos primeros números.
    numbers: [u32; 2],
    /// Vídeo inverso: así se ve el cursor de un editor.
    inverse: bool,
    /// Un signo UTF-8 a medias: lo leído y los bytes que faltan.
    partial: (u32, u8),
}

impl Term {
    /// Borra la pantalla y empieza arriba.
    pub fn new(width: u32, height: u32, paint: Paint) -> Self {
        let mut term = Self {
            width,
            height,
            column: 0,
            row: 0,
            scale: scale_for(width, height),
            escape: 0,
            numbers: [0; 2],
            inverse: false,
            partial: (0, 0),
        };
        term.clear(paint);
        term
    }

    fn fill(&self, x: u32, y: u32, width: u32, height: u32, color: u32, paint: Paint) {
        for line in y..(y + height).min(self.height) {
            for dot in x..(x + width).min(self.width) {
                paint(dot, line, color);
            }
        }
    }
    fn clear(&mut self, paint: Paint) {
        self.fill(0, 0, self.width, self.height, PAPER, paint);
        (self.column, self.row) = (0, 0);
    }

    /// Junta los bytes UTF-8; `None` hasta tener el signo entero.
    fn decode(&mut self, byte: u8) -> Option<char> {
        let (code, missing) = self.partial;
        self.partial = match byte {
            0x80..=0xBF if missing > 0 => (code << 6 | u32::from(byte & 0x3F), missing - 1),
            0xC2..=0xDF => (u32::from(byte & 0x1F), 1),
            0xE0..=0xEF => (u32::from(byte & 0x0F), 2),
            0xF0..=0xF4 => (u32::from(byte & 0x07), 3),
            _ => {
                self.partial = (0, 0);
                return Some(if byte.is_ascii() {
                    char::from(byte)
                } else {
                    '?'
                });
            }
        };
        match self.partial {
            (code, 0) => Some(char::from_u32(code).unwrap_or('?')),
            _ => None,
        }
    }

    /// Dibuja un byte de un texto UTF-8. El retroceso solo mueve: el espacio que le sigue
    /// borra el signo.
    pub fn put(&mut self, byte: u8, paint: Paint) {
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        // Secuencias ANSI: posición (`H`), borrar (`J`, `K`) e inverso (`m`).
        match (self.escape, byte) {
            (0, 0x1B) => {
                self.escape = 1;
                return;
            }
            (0, _) => {}
            (1, b'[') => {
                (self.escape, self.numbers) = (2, [0; 2]);
                return;
            }
            (2 | 3, b'0'..=b'9') => {
                let number = &mut self.numbers[usize::from(self.escape - 2)];
                *number = (*number * 10 + u32::from(byte - b'0')).min(9999);
                return;
            }
            (2 | 3, b';') => {
                self.escape = 3;
                return;
            }
            _ => {
                let was = core::mem::replace(&mut self.escape, 0);
                if was >= 2 {
                    self.command(byte, paint);
                }
                return;
            }
        }
        let Some(sign) = self.decode(byte) else {
            return;
        };
        if byte == 8 {
            // Desde el principio de una línea, al final de la anterior.
            if self.column == 0 && self.row > 0 {
                self.row -= 1;
                self.column = self.width / cell_x;
            }
            self.column = self.column.saturating_sub(1);
            return;
        }
        if byte == b'\n' || self.column >= self.width / cell_x {
            (self.column, self.row) = (0, self.row + 1);
            if self.row >= self.height / cell_y {
                self.clear(paint);
            }
            self.fill(0, self.row * cell_y, self.width, cell_y, PAPER, paint);
        }
        if byte == b'\n' || byte == b'\r' {
            return;
        }
        let (x, y) = (self.column * cell_x, self.row * cell_y);
        let (paper, ink) = match self.inverse {
            true => (INK, PAPER),
            false => (PAPER, INK),
        };
        self.fill(x, y, cell_x, cell_y, paper, paint);
        let scale = self.scale;
        for line in 0..font::HEIGHT {
            let bits = font::row(sign, line);
            for dot in 0..font::WIDTH {
                if bits & (0x80 >> dot) != 0 {
                    let (x, y) = (x + dot * scale, y + line * scale);
                    self.fill(x, y, scale, scale, ink, paint);
                }
            }
        }
        self.column += 1;
    }

    fn command(&mut self, last: u8, paint: Paint) {
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        let [first, second] = self.numbers;
        match last {
            b'H' => {
                self.row = first.clamp(1, (self.height / cell_y).max(1)) - 1;
                self.column = second.clamp(1, (self.width / cell_x).max(1)) - 1;
            }
            b'J' => self.clear(paint),
            b'K' => {
                let x = self.column * cell_x;
                let y = self.row * cell_y;
                self.fill(x, y, self.width.saturating_sub(x), cell_y, PAPER, paint);
            }
            b'm' => self.inverse = first == 7,
            _ => {}
        }
    }

    /// Borra el último signo de la línea.
    pub fn erase(&mut self, paint: Paint) {
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        if self.column > 0 {
            self.column -= 1;
            self.fill(
                self.column * cell_x,
                self.row * cell_y,
                cell_x,
                cell_y,
                PAPER,
                paint,
            );
        }
    }
}
