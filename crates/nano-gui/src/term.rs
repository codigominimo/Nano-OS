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

    /// Dibuja un byte ASCII. El retroceso solo mueve: el espacio que le sigue
    /// borra el signo.
    pub fn put(&mut self, byte: u8, paint: Paint) {
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        // De las secuencias ANSI solo se atiende la de borrar la pantalla.
        match (self.escape, byte) {
            (0, 0x1B) => {
                self.escape = 1;
                return;
            }
            (0, _) => {}
            (1, b'[') | (2, b'0'..=b'9' | b';') => {
                self.escape = 2;
                return;
            }
            _ => {
                self.escape = 0;
                if byte == b'J' {
                    self.clear(paint);
                }
                return;
            }
        }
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
        self.fill(x, y, cell_x, cell_y, PAPER, paint);
        let scale = self.scale;
        for line in 0..font::HEIGHT {
            let bits = font::row(byte, line);
            for dot in 0..font::WIDTH {
                if bits & (0x80 >> dot) != 0 {
                    let (x, y) = (x + dot * scale, y + line * scale);
                    self.fill(x, y, scale, scale, INK, paint);
                }
            }
        }
        self.column += 1;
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
