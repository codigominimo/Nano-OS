//! Texto en pantalla para las consolas: al llegar abajo se desplaza una línea.
//! Los colores se entregan como `0x00RRGGBB`.
use crate::console_font as font;
use nano_abi::style::color;

const CELL_X: u32 = font::WIDTH;
const CELL_Y: u32 = font::HEIGHT;

/// Aumento entero de la letra: a 1366x768 y 1920x1080, ninguno, como la consola
/// de Linux; en pantallas muy densas, al doble o más.
fn scale_for(width: u32, height: u32) -> u32 {
    (width / 1280).min(height / 720).clamp(1, 4)
}
const INK: u32 = color::TEXT;
const PAPER: u32 = color::BACKGROUND;
/// Lo que hay escrito en una celda: de la pantalla no se puede leer.
#[derive(Clone, Copy, PartialEq)]
pub struct Cell {
    sign: char,
    ink: u32,
    inverse: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            sign: ' ',
            ink: INK,
            inverse: false,
        }
    }
}

/// Cuántas celdas necesita una pantalla de `width` por `height`.
pub fn cells(width: u32, height: u32) -> usize {
    let scale = scale_for(width, height);
    (width / (CELL_X * scale)) as usize * (height / (CELL_Y * scale)) as usize
}
/// Cómo se pinta un punto de la pantalla: columna, fila y color.
pub type Paint<'a> = &'a mut dyn FnMut(u32, u32, u32);

pub struct Term<C> {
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
    /// Color de lo que se escribe.
    ink: u32,
    bold: bool,
    /// Lo escrito, fila a fila; `cells(width, height)` celdas.
    cells: C,
    /// Dónde está dibujado el cursor.
    cursor: Option<(u32, u32)>,
}

impl<C: AsMut<[Cell]>> Term<C> {
    /// Borra la pantalla y empieza arriba.
    pub fn new(width: u32, height: u32, cells: C, paint: Paint) -> Self {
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
            ink: INK,
            bold: false,
            cells,
            cursor: None,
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
        self.cells.as_mut().fill(Cell::default());
        self.cursor = None;
    }

    /// Columnas y filas enteras que caben.
    fn size(&self) -> (u32, u32) {
        let columns = self.width / (CELL_X * self.scale);
        (columns, self.height / (CELL_Y * self.scale))
    }

    fn cell(&mut self, column: u32, row: u32) -> Option<&mut Cell> {
        let columns = self.size().0;
        let at = (row * columns + column) as usize;
        self.cells.as_mut().get_mut(at).filter(|_| column < columns)
    }

    fn draw(&self, column: u32, row: u32, cell: Cell, paint: Paint) {
        let at = (column * CELL_X * self.scale, row * CELL_Y * self.scale);
        let colors = match cell.inverse {
            true => (PAPER, cell.ink),
            false => (cell.ink, PAPER),
        };
        self.glyph(at, cell.sign, colors, paint);
    }

    /// Sube todo una fila. Solo se redibujan las celdas que cambian.
    fn scroll(&mut self, paint: Paint) {
        let (columns, rows) = self.size();
        for row in 0..rows {
            for column in 0..columns {
                let below = self.cell(column, row + 1).map(|c| *c);
                let next = below.unwrap_or_default();
                if let Some(cell) = self.cell(column, row)
                    && *cell != next
                {
                    *cell = next;
                    self.draw(column, row, next, paint);
                }
            }
        }
    }
    fn glyph(&self, (x, y): (u32, u32), sign: char, (ink, paper): (u32, u32), paint: Paint) {
        let scale = self.scale;
        self.fill(x, y, CELL_X * scale, CELL_Y * scale, paper, paint);
        for line in 0..font::HEIGHT {
            let bits = font::row(sign, line);
            for dot in 0..font::WIDTH {
                if bits & (0x80 >> dot) != 0 {
                    let (x, y) = (x + dot * scale, y + line * scale);
                    self.fill(x, y, scale, scale, ink, paint);
                }
            }
        }
    }

    /// Dibuja el cursor donde se escribirá, como una raya bajo la celda.
    pub fn show_cursor(&mut self, paint: Paint) {
        self.hide_cursor(paint);
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        if self.column < self.width / cell_x {
            let (x, y) = (self.column * cell_x, self.row * cell_y);
            let thick = 2 * self.scale;
            self.fill(x, y + cell_y - thick, cell_x, thick, color::TEXT, paint);
            self.cursor = Some((self.column, self.row));
        }
    }

    /// Quita el cursor y repone el signo que hubiera debajo.
    pub fn hide_cursor(&mut self, paint: Paint) {
        let Some((column, row)) = self.cursor.take() else {
            return;
        };
        let cell = self.cell(column, row).map(|c| *c).unwrap_or_default();
        self.draw(column, row, cell, paint);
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
            let rows = (self.height / cell_y).max(1);
            if self.row >= rows {
                self.scroll(paint);
                self.row = rows - 1;
            }
            self.blank(self.row, 0, paint);
        }
        if byte == b'\n' || byte == b'\r' {
            return;
        }
        let cell = Cell {
            sign,
            ink: self.ink,
            inverse: self.inverse,
        };
        let (column, row) = (self.column, self.row);
        if let Some(kept) = self.cell(column, row) {
            *kept = cell;
        }
        self.draw(column, row, cell, paint);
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
            b'K' => self.blank(self.row, self.column, paint),
            b'm' => {
                self.style(first);
                if second != 0 {
                    self.style(second);
                }
            }
            _ => {}
        }
    }

    /// Borra desde `column` hasta el final de la fila.
    fn blank(&mut self, row: u32, column: u32, paint: Paint) {
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        for at in column..self.size().0 {
            if let Some(cell) = self.cell(at, row) {
                *cell = Cell::default();
            }
        }
        let x = column * cell_x;
        let width = self.width.saturating_sub(x);
        self.fill(x, row * cell_y, width, cell_y, PAPER, paint);
    }

    /// Un parámetro de `ESC[…m`.
    fn style(&mut self, code: u32) {
        match code {
            0 => (self.ink, self.bold, self.inverse) = (INK, false, false),
            1 => self.bold = true,
            7 => self.inverse = true,
            27 => self.inverse = false,
            31 => self.ink = color::RED,
            32 => self.ink = color::GREEN,
            33 => self.ink = color::YELLOW,
            34 => self.ink = color::BLUE,
            39 => self.ink = INK,
            90 => self.ink = color::DIM,
            _ => {}
        }
    }

    /// Borra el último signo de la línea.
    pub fn erase(&mut self, paint: Paint) {
        let (cell_x, cell_y) = (CELL_X * self.scale, CELL_Y * self.scale);
        if self.column > 0 {
            self.column -= 1;
            if let Some(cell) = self.cell(self.column, self.row) {
                *cell = Cell::default();
            }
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

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    /// La pantalla de dos filas que deja `text`.
    fn screen(text: &str) -> Vec<u32> {
        let (width, height) = (10 * CELL_X, 2 * CELL_Y);
        let mut dots = vec![0; (width * height) as usize];
        let mut paint = |x, y, color| dots[(y * width + x) as usize] = color;
        let kept = vec![Cell::default(); cells(width, height)];
        let mut term = Term::new(width, height, kept, &mut paint);
        for byte in text.bytes() {
            term.put(byte, &mut paint);
        }
        dots
    }

    #[test]
    fn scrolls_instead_of_clearing() {
        assert_eq!(screen("one\ntwo\nsix"), screen("two\nsix"));
        assert_ne!(screen("one\ntwo\nsix"), screen("six"));
    }
}
