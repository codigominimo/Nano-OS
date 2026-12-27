//! La consola del sistema instalado, igual en todas las arquitecturas. Recibe
//! un byte cada vez, así que no bloquea; lo que hay que hacer lo devuelve para
//! que lo ejecute la plataforma. Vive en el kernel: sirve aunque los programas
//! fallen.

use core::fmt::Write;
use nano_abi::tr;

const PROMPT: &str = "nano> ";
const MAX: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Memory,
    Services,
    Reboot,
    /// Apagar la máquina.
    Poweroff,
    /// Terminar el sistema como al acabar sus programas.
    Exit,
    /// Una orden de archivos, entera: la ejecuta [crate::files::run].
    File(Line),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    bytes: [u8; MAX],
    length: usize,
}

impl Line {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

pub struct Shell {
    line: [u8; MAX],
    length: usize,
}

impl Default for Shell {
    fn default() -> Self {
        Shell {
            line: [0; MAX],
            length: 0,
        }
    }
}

impl Shell {
    pub fn prompt(&mut self, out: &mut impl Write) {
        self.length = 0;
        let _ = out.write_str(PROMPT);
    }

    /// Un byte tecleado. Devuelve la orden al completar su línea; tras
    /// ejecutarla hay que volver a llamar a [`Self::prompt`].
    pub fn feed(&mut self, byte: u8, out: &mut impl Write) -> Option<Command> {
        match byte {
            b'\r' | b'\n' => {
                let _ = out.write_str("\n");
                return self.run(out);
            }
            8 | 127 if self.length > 0 => {
                self.length -= 1;
                let _ = out.write_str("\x08 \x08");
            }
            b' '..=b'~' if self.length < MAX => {
                self.line[self.length] = byte;
                self.length += 1;
                let _ = out.write_char(char::from(byte));
            }
            _ => {}
        }
        None
    }

    fn run(&mut self, out: &mut impl Write) -> Option<Command> {
        let command = parse(&self.line[..self.length], out);
        if command.is_none() {
            self.prompt(out);
        }
        command
    }
}

/// La orden de `line`; lo que no necesita a la plataforma se responde aquí.
pub fn parse(line: &[u8], out: &mut impl Write) -> Option<Command> {
    let line = line.trim_ascii();
    let order = line.split(|&b| b == b' ').next().unwrap_or_default();
    if matches!(
        order,
        b"ls"
            | b"cd"
            | b"pwd"
            | b"cat"
            | b"echo"
            | b"rm"
            | b"cp"
            | b"mv"
            | b"touch"
            | b"df"
            | b"lsblk"
    ) {
        let length = line.len().min(MAX);
        let mut bytes = [0; MAX];
        bytes[..length].copy_from_slice(&line[..length]);
        return Some(Command::File(Line { bytes, length }));
    }
    match line {
        b"free" | b"memory" => Some(Command::Memory),
        b"ps" | b"services" => Some(Command::Services),
        b"reboot" => Some(Command::Reboot),
        b"poweroff" | b"shutdown" | b"halt" => Some(Command::Poweroff),
        b"exit" | b"logout" => Some(Command::Exit),
        b"" => None,
        b"uname" | b"uname -a" => {
            let _ = writeln!(out, "Nano OS {}", env!("CARGO_PKG_VERSION"));
            None
        }
        b"help" => {
            let _ = writeln!(
                out,
                "{}: ls cd pwd cat echo cp mv rm touch df lsblk free ps uname reboot poweroff exit help",
                tr!("commands", "órdenes")
            );
            None
        }
        _ => {
            let _ = writeln!(
                out,
                "{}",
                tr!(
                    "unknown command; try help",
                    "orden desconocida; prueba help"
                )
            );
            None
        }
    }
}

/// Respuesta a una orden pedida por un programa; lo que no cabe se corta.
pub struct Output<'a> {
    pub buffer: &'a mut [u8],
    pub length: usize,
}

impl Write for Output<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let room = &mut self.buffer[self.length..];
        let taken = text.len().min(room.len());
        room[..taken].copy_from_slice(&text.as_bytes()[..taken]);
        self.length += taken;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    fn type_in(shell: &mut Shell, out: &mut String, text: &str) -> Option<Command> {
        text.bytes().find_map(|byte| shell.feed(byte, out))
    }

    #[test]
    fn reads_lines_with_corrections() {
        let (mut shell, mut out) = (Shell::default(), String::new());
        assert_eq!(
            type_in(&mut shell, &mut out, "memorz\x7fy\n"),
            Some(Command::Memory)
        );
        shell.prompt(&mut out);
        assert_eq!(type_in(&mut shell, &mut out, "what\n"), None);
        assert!(out.ends_with(PROMPT));
        assert_eq!(
            type_in(&mut shell, &mut out, " exit \r"),
            Some(Command::Exit)
        );
    }

    #[test]
    fn long_lines_are_cut() {
        let (mut shell, mut out) = (Shell::default(), String::new());
        for _ in 0..100 {
            assert_eq!(shell.feed(b'a', &mut out), None);
        }
        assert_eq!(out.len(), MAX);
    }
}
