//! Texto de las ventanas, con la misma letra de 8×16 que la consola.

use crate::console_font;

/// ¿Está encendido el punto (`x`, `y`) de `text`?
pub fn lit(text: &[u8], x: i32, y: i32) -> bool {
    let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
        return false;
    };
    y < console_font::HEIGHT
        && text
            .utf8_chunks()
            .flat_map(|chunk| chunk.valid().chars())
            .nth((x / console_font::WIDTH) as usize)
            .is_some_and(|c| console_font::row(c, y) & (0x80 >> (x % console_font::WIDTH)) != 0)
}
