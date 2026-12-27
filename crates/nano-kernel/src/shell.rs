//! La consola del sistema instalado, igual en todas las arquitecturas. Recibe
//! un byte cada vez, así que no bloquea; lo que hay que hacer lo devuelve para
//! que lo ejecute la plataforma. Vive en el kernel: sirve aunque los programas
//! fallen.

use alloc::vec::Vec;
use core::fmt::Write;
use nano_abi::{LINE_BYTES, tr};

const PROMPT: &str = "nano> ";

#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Una aplicación y sus argumentos.
    Run(Line),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line(Vec<u8>);

impl Line {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Default)]
pub struct Shell {
    line: Vec<u8>,
}

impl Shell {
    pub fn prompt(&mut self, out: &mut impl Write) {
        self.line.clear();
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
            8 | 127 if !self.line.is_empty() => {
                self.line.pop();
                let _ = out.write_str("\x08 \x08");
            }
            b' '..=b'~' if self.line.len() < LINE_BYTES => {
                self.line.push(byte);
                let _ = out.write_char(char::from(byte));
            }
            _ => {}
        }
        None
    }

    fn run(&mut self, out: &mut impl Write) -> Option<Command> {
        let command = parse(&self.line, out);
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
    // `nano run` lanza un programa; el resto de `nano` es de archivos.
    let manages = order == b"nano" && line.split(|&b| b == b' ').nth(1) != Some(b"run");
    if manages
        || matches!(
            order,
            b"ls"
                | b"cd"
                | b"pwd"
                | b"cat"
                | b"echo"
                | b"rm"
                | b"mkdir"
                | b"cp"
                | b"mv"
                | b"touch"
                | b"df"
                | b"lsblk"
        )
    {
        let length = line.len().min(LINE_BYTES);
        return Some(Command::File(Line(line[..length].to_vec())));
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
                "{}: ls cd pwd cat echo cp mv rm mkdir touch df lsblk nano free ps uname reboot poweroff exit help",
                tr!("commands", "órdenes")
            );
            None
        }
        _ => {
            let length = line.len().min(LINE_BYTES);
            Some(Command::Run(Line(line[..length].to_vec())))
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
        // Lo que no es una orden propia se busca como aplicación.
        assert_eq!(
            type_in(&mut shell, &mut out, "hello 3\n"),
            Some(Command::Run(Line(b"hello 3".to_vec())))
        );
        shell.prompt(&mut out);
        assert!(out.ends_with(PROMPT));
        assert_eq!(
            type_in(&mut shell, &mut out, " exit \r"),
            Some(Command::Exit)
        );
    }

    #[test]
    fn long_lines_are_cut() {
        let (mut shell, mut out) = (Shell::default(), String::new());
        for _ in 0..LINE_BYTES + 20 {
            assert_eq!(shell.feed(b'a', &mut out), None);
        }
        assert_eq!(out.len(), LINE_BYTES);
    }
}
