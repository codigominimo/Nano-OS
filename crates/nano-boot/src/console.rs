//! Consola del instalador: escribe en el puerto serie y en la pantalla del
//! firmware, y lee líneas del puerto serie o de un teclado PS/2 o USB.

use crate::cpu::{inb, rdtsc};
use crate::modules::{usb_input, virtio_gpu, virtio_input};
use crate::serial::{self, Serial};
use crate::uefi::Display;
use alloc::string::String;
use core::cell::UnsafeCell;
use core::fmt;
use nano_abi::input::Event;
use nano_gui::font;
use nano_kernel::input::Decoder;

const SCALE: u32 = 2;
/// Celda de un signo, con su margen.
const CELL_X: u32 = (font::WIDTH as u32 + 1) * SCALE;
const CELL_Y: u32 = (font::HEIGHT as u32 + 2) * SCALE;
const INK: u32 = 0x00EC_EFF4;
const PAPER: u32 = 0x0010_2A3B;
const LINE_MAX: usize = 120;

/// La letra de pantalla no tiene tildes.
fn plain(character: char) -> u8 {
    match character {
        'á' | 'Á' => b'a',
        'é' | 'É' => b'e',
        'í' | 'Í' => b'i',
        'ó' | 'Ó' => b'o',
        'ú' | 'Ú' => b'u',
        'ñ' | 'Ñ' => b'n',
        _ => u8::try_from(character).unwrap_or(b' '),
    }
}

struct Mirror(UnsafeCell<Option<Console>>);
// SAFETY: un solo procesador; `take` impide usarla dos veces a la vez.
unsafe impl Sync for Mirror {}

/// Copia en pantalla de lo que sale por el puerto serie: en un PC real suele
/// ser lo único que se puede ver.
static MIRROR: Mirror = Mirror(UnsafeCell::new(None));

/// # Safety
/// `screen` debe seguir mapeada hasta `unmirror`.
pub unsafe fn mirror(screen: Display) {
    // SAFETY: la promesa de quien llama y el acceso único de `Mirror`.
    unsafe { *MIRROR.0.get() = Some(Console::blank(Some(screen))) };
}

pub fn unmirror() {
    // SAFETY: acceso único, ver `Mirror`.
    unsafe { *MIRROR.0.get() = None };
}

/// Lee del puerto serie o de un teclado sin ocupar la pantalla.
pub struct Keys(Console);

impl Default for Keys {
    fn default() -> Self {
        Self(Console {
            screen: None,
            column: 0,
            row: 0,
            keyboard: Decoder::default(),
        })
    }
}

impl Keys {
    pub fn key(&mut self) -> Option<u8> {
        self.0.key()
    }
}

/// Fuera de `MIRROR` mientras dibuja: un fallo al dibujar no vuelve a entrar.
pub fn echo(text: &str) {
    // SAFETY: acceso único, ver `Mirror`.
    let taken = unsafe { (*MIRROR.0.get()).take() };
    if let Some(mut console) = taken {
        console.show(text);
        // SAFETY: ídem.
        unsafe { *MIRROR.0.get() = Some(console) };
    }
}

pub struct Console {
    /// Ya mapeada por quien la entrega.
    screen: Option<Display>,
    column: u32,
    row: u32,
    keyboard: Decoder,
}

impl Console {
    /// # Safety
    /// El búfer de `screen`, si lo hay, debe estar mapeado.
    pub unsafe fn new(screen: Option<Display>) -> Self {
        // Esta consola pasa a ser la dueña de la pantalla. Si ya copiaba el
        // puerto serie, sigue debajo de lo escrito.
        // SAFETY: acceso único, ver `Mirror`.
        let copying = unsafe { (*MIRROR.0.get()).take() };
        match copying {
            Some(console) if screen.is_some() => console,
            _ => Self::blank(screen),
        }
    }

    fn blank(screen: Option<Display>) -> Self {
        let mut console = Self {
            screen,
            column: 0,
            row: 0,
            keyboard: Decoder::default(),
        };
        console.clear();
        console
    }
    fn fill(&self, x: u32, y: u32, width: u32, height: u32, color: u32) {
        let Some(screen) = self.screen else {
            return;
        };
        for line in y..(y + height).min(screen.height) {
            for dot in x..(x + width).min(screen.width) {
                let at = (u64::from(line) * u64::from(screen.stride) + u64::from(dot)) * 4;
                // SAFETY: dentro de la pantalla, que está mapeada.
                unsafe { ((screen.base + at) as *mut u32).write_volatile(color) };
            }
        }
    }

    fn clear(&mut self) {
        if let Some(screen) = self.screen {
            self.fill(0, 0, screen.width, screen.height, PAPER);
        }
        (self.column, self.row) = (0, 0);
    }

    /// Los colores elegidos son grises azulados: no importa el orden RGB/BGR.
    fn draw(&mut self, byte: u8) {
        let Some(screen) = self.screen else {
            return;
        };
        // Retroceso: el espacio que le sigue borra el signo.
        if byte == 8 {
            self.column = self.column.saturating_sub(1);
            return;
        }
        if byte == b'\n' || self.column >= screen.width / CELL_X {
            (self.column, self.row) = (0, self.row + 1);
            // Sin desplazamiento: se empieza otra pantalla.
            if self.row >= screen.height / CELL_Y {
                self.clear();
            }
            self.fill(0, self.row * CELL_Y, screen.width, CELL_Y, PAPER);
            if byte == b'\n' {
                return;
            }
        }
        let (x, y) = (self.column * CELL_X, self.row * CELL_Y);
        self.fill(x, y, CELL_X, CELL_Y, PAPER);
        for (line, bits) in (0..).zip(font::glyph(byte)) {
            for dot in 0..font::WIDTH as u32 {
                if bits & (0x10 >> dot) != 0 {
                    self.fill(x + dot * SCALE, y + line * SCALE, SCALE, SCALE, INK);
                }
            }
        }
        self.column += 1;
    }

    fn show(&mut self, text: &str) {
        for character in text.chars() {
            self.draw(plain(character));
        }
        virtio_gpu::present(true);
    }

    fn key(&mut self) -> Option<u8> {
        if let Some(byte) = serial::read() {
            return Some(if byte == b'\r' { b'\n' } else { byte });
        }
        let status = inb(0x64);
        // Un byte del ratón sin recoger taparía al teclado.
        if status & 0x21 == 0x21 {
            inb(0x60);
        }
        // Hay un byte y no es del ratón.
        if status & 0x21 == 0x01
            && let Some(Event::Key(key)) = self.keyboard.keyboard(inb(0x60))
        {
            return Some(key);
        }
        let mut typed = None;
        let mut keep = |event| {
            if let Event::Key(key) = event {
                typed.get_or_insert(key);
            }
        };
        usb_input::poll(&mut keep);
        virtio_input::poll(&mut keep);
        typed
    }

    /// Espera una línea, mostrando lo que se escribe.
    pub fn line(&mut self) -> String {
        use fmt::Write;
        let mut line = String::new();
        loop {
            let Some(byte) = self.key() else {
                let pause = rdtsc() + 100_000;
                while rdtsc() < pause {
                    core::hint::spin_loop();
                }
                continue;
            };
            match byte {
                b'\n' => {
                    let _ = self.write_str("\n");
                    return line;
                }
                8 | 127 => {
                    if line.pop().is_some() {
                        let _ = Serial.write_str("\x08 \x08");
                        if self.column > 0 {
                            self.column -= 1;
                            self.fill(
                                self.column * CELL_X,
                                self.row * CELL_Y,
                                CELL_X,
                                CELL_Y,
                                PAPER,
                            );
                            virtio_gpu::present(true);
                        }
                    }
                }
                b' '..=b'~' if line.len() < LINE_MAX => {
                    let character = char::from(byte);
                    line.push(character);
                    let _ = self.write_char(character);
                }
                _ => {}
            }
        }
    }
}

impl fmt::Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        Serial.write_str(text)?;
        self.show(text);
        Ok(())
    }
}
