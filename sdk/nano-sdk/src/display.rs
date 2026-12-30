//! La pantalla entera, sin ventanas. Permiso `display`. Al terminar la
//! aplicación vuelve la consola.

use crate::{Error, sys};
use nano_abi::{DISPLAY_BASE, call};

/// Píxeles de 32 bits, fila a fila.
pub struct Display {
    pub width: usize,
    pub height: usize,
    stride: usize,
    bgr: bool,
    pixels: &'static mut [u32],
}

/// Se queda la pantalla. Solo puede haber un [`Display`] a la vez.
pub fn open() -> Result<Display, Error> {
    let mut info = [0_u32; 4];
    // SAFETY: el búfer es escribible y de 16 bytes.
    let base = unsafe { sys::call(call::DISPLAY_OPEN, (&raw mut info) as u64, 0, 0) };
    if base != DISPLAY_BASE {
        return Err(Error::from_code(base));
    }
    let [width, height, stride, bgr] = info.map(|v| v as usize);
    // SAFETY: el kernel mapeó `stride * height` píxeles solo para este proceso.
    let pixels = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, stride * height) };
    Ok(Display {
        width,
        height,
        stride,
        bgr: bgr != 0,
        pixels,
    })
}

impl Display {
    /// El píxel de un color `0xRRGGBB` en esta pantalla.
    fn native(&self, color: u32) -> u32 {
        match self.bgr {
            true => color,
            false => (color & 0xFF00) | (color >> 16 & 0xFF) | (color & 0xFF) << 16,
        }
    }

    /// Pinta un rectángulo de color `0xRRGGBB`, recortado a la pantalla.
    pub fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, color: u32) {
        let color = self.native(color);
        let right = x.saturating_add(width).min(self.width);
        for row in y..y.saturating_add(height).min(self.height) {
            let start = row * self.stride;
            if x < right {
                self.pixels[start + x..start + right].fill(color);
            }
        }
    }

    pub fn clear(&mut self, color: u32) {
        self.fill(0, 0, self.width, self.height, color);
    }
}
