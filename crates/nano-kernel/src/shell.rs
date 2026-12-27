//! La consola del sistema instalado, igual en todas las arquitecturas. Recibe
//! un byte cada vez, así que no bloquea; lo que hay que hacer lo devuelve para
//! que lo ejecute la plataforma. Vive en el kernel: sirve aunque los programas
//! fallen.

use core::fmt::Write;
use nano_abi::tr;

const PROMPT: &str = "nano> ";
const MAX: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Memory,
    Services,
    Reboot,
    /// Apagar la máquina.
    Poweroff,
    /// Terminar el sistema como al acabar sus programas.
    Exit,
}

#[derive(Default)]
pub struct Shell {
    line: [u8; MAX],
    length: usize,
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
    match line.trim_ascii() {
        b"memory" => Some(Command::Memory),
        b"services" => Some(Command::Services),
        b"reboot" => Some(Command::Reboot),
        b"poweroff" => Some(Command::Poweroff),
        b"exit" => Some(Command::Exit),
        b"" => None,
        b"help" => {
            let _ = writeln!(
                out,
                "{}: help memory services reboot poweroff exit",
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
