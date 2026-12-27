//! Teclado de matriz conectado a líneas GPIO, como lo describe el árbol de
//! dispositivos (`gpio-matrix-keypad`). Se excita una columna cada vez y se leen
//! las filas. Sin diodos, tres teclas a la vez pueden aparentar una cuarta.

/// Ocho líneas de entrada y salida, un bit cada una.
pub trait Gpio {
    /// Pone como salidas las de `mask`; las demás, entradas.
    fn outputs(&mut self, mask: u8);
    fn set(&mut self, mask: u8, values: u8);
    fn get(&mut self) -> u8;
}

pub const LINES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keypad {
    /// Línea GPIO de cada fila y columna.
    pub rows: [u8; LINES],
    pub columns: [u8; LINES],
    pub size: (u8, u8),
    pub active_low: bool,
    /// Código de tecla de Linux por fila y columna.
    pub keys: [u16; LINES * LINES],
}

/// Usos HID de los códigos de tecla de Linux 0 a 58; 0 si no se atiende.
const USAGES: [u8; 59] = [
    0, 0x29, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E, 0x2A, 0x2B,
    0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30, 0x28, 0, 0x04, 0x16,
    0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x35, 0, 0x31, 0x1D, 0x1B, 0x06, 0x19,
    0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0, 0, 0, 0x2C, 0x39,
];

/// Bits de modificador del informe de arranque.
fn modifier(code: u16) -> u8 {
    match code {
        29 => 1 << 0,
        42 => 1 << 1,
        56 => 1 << 2,
        54 => 1 << 5,
        100 => 1 << 6,
        _ => 0,
    }
}

#[derive(Default)]
pub struct Scanner {
    last: [u8; 8],
    reported: [u8; 8],
}

impl Scanner {
    pub const EMPTY: Self = Self {
        last: [0; 8],
        reported: [0; 8],
    };

    /// Recorre la matriz. Devuelve un informe de arranque cuando lo pulsado
    /// cambia y se repite en dos pasadas seguidas, para quitar los rebotes.
    pub fn scan(&mut self, keypad: &Keypad, gpio: &mut impl Gpio) -> Option<[u8; 8]> {
        let rows = usize::from(keypad.size.0).min(LINES);
        let columns = &keypad.columns[..usize::from(keypad.size.1).min(LINES)];
        let bit = |line: u8| 1_u8 << (line & 7);
        let all = columns.iter().fold(0, |mask, &line| mask | bit(line));
        let idle = if keypad.active_low { all } else { 0 };
        gpio.outputs(all);
        let mut report = [0_u8; 8];
        let mut used = 2;
        for (column, &line) in columns.iter().enumerate() {
            gpio.set(all, idle ^ bit(line));
            let mut read = gpio.get();
            if keypad.active_low {
                read = !read;
            }
            for (row, &input) in keypad.rows[..rows].iter().enumerate() {
                if read & bit(input) == 0 {
                    continue;
                }
                let code = keypad.keys[row * LINES + column];
                report[0] |= modifier(code);
                let usage = USAGES.get(usize::from(code)).copied().unwrap_or(0);
                if usage != 0 && used < report.len() {
                    report[used] = usage;
                    used += 1;
                }
            }
        }
        gpio.set(all, idle);
        let stable = report == self.last;
        self.last = report;
        if !stable || report == self.reported {
            return None;
        }
        self.reported = report;
        Some(report)
    }
}
