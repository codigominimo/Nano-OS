//! Texto en pantalla para las consolas: sin desplazamiento, al llenarse se
//! empieza otra. Los colores son grises azulados: no importa el orden RGB/BGR.

use crate::font;

/// Celda de un signo sin ampliar, con su margen.
const CELL_X: u32 = font::WIDTH as u32 + 1;
const CELL_Y: u32 = font::HEIGHT as u32 + 2;

/// Aumento de la letra según la pantalla: que quepan al menos unas cien
/// columnas y cuarenta líneas, sin quedar diminuta en las grandes.
fn scale_for(width: u32, height: u32) -> u32 {
    (width / 640).min(height / 360).clamp(1, 4)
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
        if byte == 8 {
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
        for (line, bits) in (0..).zip(font::glyph(byte)) {
            for dot in 0..font::WIDTH as u32 {
                if bits & (0x10 >> dot) != 0 {
                    let (x, y) = (x + dot * self.scale, y + line * self.scale);
                    self.fill(x, y, self.scale, self.scale, INK, paint);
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
