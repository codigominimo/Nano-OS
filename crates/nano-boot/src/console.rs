//! Consola del instalador: escribe en el puerto serie y en la pantalla del
//! firmware, y lee líneas del puerto serie o de un teclado PS/2 o USB.

use crate::cpu::{inb, rdtsc};
use crate::modules::{usb_input, virtio_gpu, virtio_input};
use crate::serial::{self, Serial};
use crate::uefi::Display;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt;
use nano_abi::input::Event;
use nano_gui::boot_filter::Filter;
use nano_gui::term::{self, Cell, Term};
use nano_kernel::input::Decoder;

const LINE_MAX: usize = 120;

/// Pinta en `screen`, que quien la entrega mantiene mapeada.
fn painter(screen: Display) -> impl FnMut(u32, u32, u32) {
    move |x, y, color: u32| {
        // En una pantalla RGB el rojo va en el byte bajo.
        let color = match screen.bgr {
            true => color,
            false => color.swap_bytes() >> 8,
        };
        let at = (u64::from(y) * u64::from(screen.stride) + u64::from(x)) * 4;
        // SAFETY: el terminal no pasa de sus medidas, que son las de la pantalla.
        unsafe { ((screen.base + at) as *mut u32).write_volatile(color) };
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
            term: None,
            screen: None,
            keyboard: Decoder::default(),
            typed: VecDeque::new(),
            filter: Filter::default(),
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
    mirrored(|console| console.copy(text));
}

/// Como `echo`, sin filtrar nada.
pub fn echo_all(text: &str) {
    mirrored(|console| console.show(text));
}

fn mirrored(write: impl FnOnce(&mut Console)) {
    // SAFETY: acceso único, ver `Mirror`.
    let taken = unsafe { (*MIRROR.0.get()).take() };
    if let Some(mut console) = taken {
        write(&mut console);
        // SAFETY: ídem.
        unsafe { *MIRROR.0.get() = Some(console) };
    }
}

pub struct Console {
    term: Option<Term<Vec<Cell>>>,
    /// Ya mapeada por quien la entrega.
    screen: Option<Display>,
    keyboard: Decoder,
    /// Lo que falta por entregar: una tecla puede dar varios bytes.
    typed: VecDeque<u8>,
    /// Lo que de la copia del puerto serie no se enseña.
    filter: Filter,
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
        let term = screen.map(|s| {
            // Antes de tener heap son cuatro líneas: no hace falta recordarlas.
            let count = match crate::heap::bytes() {
                0 => 0,
                _ => term::cells(s.width, s.height),
            };
            let kept = vec![Cell::default(); count];
            Term::new(s.width, s.height, kept, &mut painter(s))
        });
        Self {
            term,
            screen,
            keyboard: Decoder::default(),
            typed: VecDeque::new(),
            filter: Filter::default(),
        }
    }
    /// La copia del puerto serie, sin las líneas técnicas.
    fn copy(&mut self, text: &str) {
        let (Some(term), Some(screen)) = (&mut self.term, self.screen) else {
            return;
        };
        let mut paint = painter(screen);
        term.hide_cursor(&mut paint);
        self.filter.begin(text);
        for byte in text.bytes() {
            self.filter.put(byte, &mut |b| term.put(b, &mut paint));
        }
        term.show_cursor(&mut paint);
        virtio_gpu::present(true);
    }

    fn show(&mut self, text: &str) {
        if let (Some(term), Some(screen)) = (&mut self.term, self.screen) {
            let mut paint = painter(screen);
            term.hide_cursor(&mut paint);
            for byte in text.bytes() {
                term.put(byte, &mut paint);
            }
            term.show_cursor(&mut paint);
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
            self.typed.push_back(key);
            while let Some(Event::Key(key)) = self.keyboard.more() {
                self.typed.push_back(key);
            }
        }
        let typed = &mut self.typed;
        let mut keep = |event| {
            if let Event::Key(key) = event {
                typed.push_back(key);
            }
        };
        usb_input::poll(&mut keep);
        virtio_input::poll(&mut keep);
        crate::i2c::poll(&mut keep);
        crate::usb_old::poll(&mut keep);
        self.typed.pop_front()
    }
    /// Espera una línea, mostrando lo que se escribe.
    pub fn line(&mut self) -> String {
        use fmt::Write;
        let mut line = String::new();
        loop {
            let Some(byte) = self.key() else {
                // Aquí no hay procesos ni reposo: es cuando entran las
                // interrupciones de los dispositivos.
                crate::timer::service();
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
                        if let (Some(term), Some(screen)) = (&mut self.term, self.screen) {
                            let mut paint = painter(screen);
                            term.hide_cursor(&mut paint);
                            term.erase(&mut paint);
                            term.show_cursor(&mut paint);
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
