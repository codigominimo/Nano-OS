//! Continúa un principio de cuento con el modelo que trae el medio.
#![no_std]
#![no_main]

use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_ai::Model;
use nano_user::{Line, log, model_open, program, send};

program!(main);

/// El enlazador de Windows lo exige en cuanto hay coma flotante.
#[unsafe(no_mangle)]
static _fltused: i32 = 0;

const PROMPT: &str = "Once upon a time";
/// Posiciones que se calculan, incluido el principio.
const CONTEXT: usize = 80;
/// Memoria de trabajo: 192 KiB.
const SCRATCH: usize = 48 * 1024;
const LINE: usize = 80;

struct Scratch(UnsafeCell<[f32; SCRATCH]>);
// SAFETY: el proceso tiene un solo hilo.
unsafe impl Sync for Scratch {}
static MEMORY: Scratch = Scratch(UnsafeCell::new([0.0; SCRATCH]));

fn main(_: u64) -> u64 {
    let Ok(file) = model_open() else {
        log("sin modelo");
        return 1;
    };
    let Ok(model) = Model::parse(file) else {
        log("modelo no admitido");
        return 2;
    };
    // SAFETY: única referencia a la memoria de trabajo.
    let scratch = unsafe { &mut *MEMORY.0.get() };
    let mut ids = [0; 32];
    let needed = model.scratch_len(CONTEXT);
    let Some(prompt) = model.encode(PROMPT, &mut ids) else {
        return 3;
    };
    if needed > scratch.len() {
        log("el modelo no cabe en la memoria de trabajo");
        return 4;
    }
    let mut line = Line::default();
    let _ = write!(line, "contexto={CONTEXT} trabajo_bytes={}", needed * 4);
    log(line.as_str());

    let mut text = Text::default();
    PROMPT.bytes().for_each(|b| text.push(b));
    let mut token = ids[0];
    for position in 0..CONTEXT {
        let Ok(next) = model.step(token, position, CONTEXT, scratch) else {
            return 5;
        };
        token = if position + 1 < prompt {
            ids[position + 1]
        } else {
            model.decode(next, &mut |b| text.push(b));
            next
        };
    }
    text.flush();
    // Sin registro no hay a quién avisar.
    let _ = send(1, b"cuento terminado");
    0
}

/// Registra el texto en líneas cortas.
struct Text {
    bytes: [u8; LINE],
    length: usize,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            bytes: [0; LINE],
            length: 0,
        }
    }
}

impl Text {
    fn push(&mut self, byte: u8) {
        if byte == b'\n' {
            return self.flush();
        }
        self.bytes[self.length] = byte;
        self.length += 1;
        if self.length == LINE {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if let Ok(text) = core::str::from_utf8(&self.bytes[..self.length])
            && !text.is_empty()
        {
            log(text);
        }
        self.length = 0;
    }
}
