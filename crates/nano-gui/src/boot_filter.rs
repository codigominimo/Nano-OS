//! En la pantalla del arranque no se enseñan las líneas técnicas `NANO …`, que
//! siguen en el puerto serie y en `dmesg`; las de un fallo salen como error.

use nano_abi::style;

const PREFIX: &[u8] = b"NANO ";
const ROOM: usize = 160;

/// Lo que va de la línea actual mientras puede ser técnica.
pub struct Filter {
    held: [u8; ROOM],
    length: usize,
    /// La línea ya no lo es: pasa tal cual hasta el salto.
    passing: bool,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            held: [0; ROOM],
            length: 0,
            passing: false,
        }
    }
}

impl Filter {
    /// Antes de cada mensaje: uno técnico puede llegar con la línea a medias,
    /// detrás del prompt, y tampoco se enseña.
    pub fn begin(&mut self, message: &str) {
        if message.as_bytes().starts_with(PREFIX) {
            (self.length, self.passing) = (0, false);
        }
    }

    /// Entrega a `emit` lo que de `byte` deba verse.
    pub fn put(&mut self, byte: u8, emit: &mut dyn FnMut(u8)) {
        if self.passing {
            emit(byte);
            self.passing = byte != b'\n';
            return;
        }
        let technical = self.length >= PREFIX.len();
        if byte == b'\n' {
            match technical {
                true => self.report(emit),
                false => {
                    self.held[..self.length].iter().for_each(|&b| emit(b));
                    emit(b'\n');
                }
            }
            self.length = 0;
        } else if technical || PREFIX.get(self.length) == Some(&byte) {
            // Lo que no quepa de una línea técnica se pierde en pantalla.
            if self.length < ROOM {
                self.held[self.length] = byte;
                self.length += 1;
            }
        } else {
            self.held[..self.length].iter().for_each(|&b| emit(b));
            emit(byte);
            (self.length, self.passing) = (0, true);
        }
    }

    fn report(&self, emit: &mut dyn FnMut(u8)) {
        let line = self.held[PREFIX.len()..self.length].trim_ascii_end();
        let failed = [&b"=failed"[..], b"=invalid", b"panic", b"=rejected"]
            .iter()
            .any(|mark| line.windows(mark.len()).any(|w| w == *mark));
        if failed {
            for &byte in style::ERROR.as_bytes() {
                emit(byte);
            }
            emit(b' ');
            line.iter().for_each(|&b| emit(b));
            emit(b'\n');
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{string::String, vec::Vec};

    #[test]
    fn hides_a_technical_message_after_a_prompt() {
        let mut filter = Filter::default();
        let mut shown = Vec::new();
        for message in ["$ ", "NANO irq=ok\n", "ls\n"] {
            filter.begin(message);
            for byte in message.bytes() {
                filter.put(byte, &mut |b| shown.push(b));
            }
        }
        assert_eq!(shown, b"$ ls\n");
    }

    #[test]
    fn hides_technical_lines_but_not_failures() {
        let mut filter = Filter::default();
        let mut shown = Vec::new();
        let text = "NANO heap=ok\r\nNAN\nNo NANO here\nNANO net.dhcp=failed x\n$ ";
        for byte in text.bytes() {
            filter.put(byte, &mut |b| shown.push(b));
        }
        let shown = String::from_utf8(shown).unwrap();
        let wanted = std::format!("NAN\nNo NANO here\n{} net.dhcp=failed x\n$ ", style::ERROR);
        assert_eq!(shown, wanted);
    }
}
