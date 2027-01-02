//! Nano Console: los colores y las etiquetas de todo lo que sale en texto.
//! Se escribe con secuencias ANSI, que entienden el puerto serie y la pantalla.

/// Los colores de la pantalla, como `0x00RRGGBB`.
pub mod color {
    pub const BACKGROUND: u32 = 0x0010_1319;
    pub const PANEL: u32 = 0x0017_1C24;
    pub const TEXT: u32 = 0x00D7_DEE8;
    pub const DIM: u32 = 0x0089_95A5;
    pub const GREEN: u32 = 0x0063_D8A1;
    pub const BLUE: u32 = 0x0072_A7E8;
    pub const YELLOW: u32 = 0x00E5_B65D;
    pub const RED: u32 = 0x00E1_6B72;
    pub const SEPARATOR: u32 = 0x0030_3946;
}

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[90m";
pub const GREEN: &str = "\x1b[32m";
pub const BLUE: &str = "\x1b[34m";

pub const OK: &str = "\x1b[32m[ OK ]\x1b[0m";
pub const INFO: &str = "\x1b[34m[INFO]\x1b[0m";
pub const WARN: &str = "\x1b[33m[WARN]\x1b[0m";
pub const ERROR: &str = "\x1b[31m[ERROR]\x1b[0m";
