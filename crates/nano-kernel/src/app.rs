//! Aplicaciones que se cargan desde un disco: qué ejecutables se admiten, qué
//! llamadas pueden hacer y cómo se anuncia su final. Cargar y ejecutar es de
//! cada plataforma.

use crate::apkg;
use crate::elf::{self, Image};
use crate::files::Files;
use crate::memory::PAGE_SIZE;
use alloc::{string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::{APP_ABI, APP_ABI_MIN, USER_BASE, call, tr};

/// Hasta dónde llega la imagen de una aplicación en su espacio de direcciones:
/// ahí empieza la pantalla. La memoria la pone la máquina.
pub const MAX_IMAGE: u64 = 256 << 20;
/// Lo que admite cada `WRITE`.
pub const WRITE_BYTES: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    /// No es un ELF64 estático para esta arquitectura.
    Format,
    /// No dice con qué ABI se compiló.
    NoAbi,
    Abi(u32),
    /// Segmentos o entrada fuera de las reglas.
    Layout,
}

impl core::fmt::Display for Reject {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Reject::Format => f.write_str(tr!(
                "not a program for this machine",
                "no es un programa para esta máquina"
            )),
            Reject::NoAbi => f.write_str(tr!(
                "not a Nano OS application",
                "no es una aplicación de Nano OS"
            )),
            Reject::Abi(version) => {
                let text = tr!("incompatible ABI version", "versión de ABI incompatible");
                write!(f, "{text} {version}")
            }
            Reject::Layout => f.write_str(tr!("invalid executable", "ejecutable no válido")),
        }
    }
}

/// El ejecutable, si cumple el subconjunto de ELF que se admite.
pub fn check(file: &[u8], machine: u16) -> Result<Image<'_>, Reject> {
    let image = elf::executable(file, machine).ok_or(Reject::Format)?;
    let note = image.note(b"NanoOS\0", 1).ok_or(Reject::NoAbi)?;
    let abi = u32::from_le_bytes(note.try_into().map_err(|_| Reject::NoAbi)?);
    if !(APP_ABI_MIN..=APP_ABI).contains(&abi) {
        return Err(Reject::Abi(abi));
    }
    let mut entry_runs = false;
    for segment in image.segments().filter(|s| s.size > 0) {
        let start = segment.address.checked_sub(USER_BASE);
        let end = start.and_then(|s| s.checked_add(segment.size));
        if !segment.address.is_multiple_of(PAGE_SIZE)
            || end.is_none_or(|end| end > MAX_IMAGE)
            || (segment.write && segment.execute)
            || image.content(segment).is_none()
        {
            return Err(Reject::Layout);
        }
        let inside = image.entry.checked_sub(segment.address);
        entry_runs |= segment.execute && inside.is_some_and(|at| at < segment.size);
    }
    match entry_runs {
        true => Ok(image),
        false => Err(Reject::Layout),
    }
}

/// Lo que hace falta para lanzar `line`: nombre, argumentos y ejecutable ya
/// comprobado. Si no se puede, lo explica en `out`.
pub fn fetch(
    files: &mut Files,
    line: &[u8],
    machine: u16,
    out: &mut dyn Write,
) -> Option<(String, Vec<u8>, Vec<u8>)> {
    let mut parts = line.splitn(2, |&b| b == b' ');
    let name = core::str::from_utf8(parts.next()?).ok()?;
    let args = parts.next().unwrap_or_default().trim_ascii();
    if name == "nano" {
        return installed(files, args, out);
    }
    let Some(file) = files.program(name) else {
        let text = tr!("command not found", "orden no encontrada");
        let _ = writeln!(out, "{name}: {text}");
        return None;
    };
    match check(&file, machine) {
        Ok(_) => Some((String::from(name), args.to_vec(), file)),
        Err(reason) => {
            let _ = writeln!(out, "{name}: {reason}");
            None
        }
    }
}

/// `nano run <id> [argumentos]`: el programa de la versión más nueva.
fn installed(
    files: &mut Files,
    rest: &[u8],
    out: &mut dyn Write,
) -> Option<(String, Vec<u8>, Vec<u8>)> {
    let rest = rest.strip_prefix(b"run").unwrap_or_default().trim_ascii();
    let mut parts = rest.splitn(2, |&b| b == b' ');
    let id = core::str::from_utf8(parts.next()?).ok()?;
    let args = parts.next().unwrap_or_default().trim_ascii();
    let found = crate::manager::installed(files)
        .into_iter()
        .rfind(|a| a.id == id);
    let Some(data) = found.and_then(|a| files.whole(&a.path).ok()) else {
        let text = tr!("not installed", "no está instalada");
        let _ = writeln!(out, "{id}: {text}");
        return None;
    };
    match apkg::parse(&data).and_then(|p| p.program(apkg::THIS)) {
        Ok(program) => Some((String::from(id), args.to_vec(), program.to_vec())),
        Err(reason) => {
            let _ = writeln!(out, "{id}: {reason}");
            None
        }
    }
}

/// Lo único que una aplicación puede pedir: ni pantalla, ni red, ni órdenes.
pub fn allowed(number: u64) -> bool {
    matches!(
        number,
        call::VERSION | call::EXIT | call::YIELD | call::WRITE | call::ARGS
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(u64),
    /// La mató el kernel: un fallo o demasiado tiempo de CPU.
    Killed,
}

/// La aplicación en marcha. Solo hay una, en primer plano.
pub struct Job {
    pub pid: usize,
    pub name: String,
    pub args: Vec<u8>,
    /// El programa que la pidió y espera su salida; sin él, es de la consola.
    pub caller: Option<usize>,
    pub output: Vec<u8>,
    pub status: Option<Exit>,
}

impl Job {
    /// Lo que escribe, sin caracteres de control que muevan la terminal. Sale
    /// por `console` o se guarda para quien la pidió, hasta `limit` bytes.
    pub fn write(&mut self, bytes: &[u8], console: &mut dyn Write, limit: usize) {
        for &byte in bytes {
            let shown = match byte {
                b'\n' | b'\t' | b' '..=b'~' => byte,
                b'\r' => continue,
                _ => b'?',
            };
            match self.caller {
                None => {
                    let _ = console.write_char(char::from(shown));
                }
                Some(_) if self.output.len() < limit => self.output.push(shown),
                Some(_) => {}
            }
        }
    }

    /// La línea que cierra la ejecución.
    pub fn report(&self, out: &mut dyn Write) {
        let name = &self.name;
        let _ = match self.status {
            Some(Exit::Code(code)) => {
                writeln!(
                    out,
                    "{name}: {} {code}",
                    tr!("exit code", "código de salida")
                )
            }
            _ => writeln!(out, "{name}: {}", tr!("killed", "terminada por el sistema")),
        };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloc::{string::String, vec};

    const MACHINE: u16 = elf::RISCV;

    /// Un ELF mínimo: un segmento de código y la nota.
    pub(crate) fn program(machine: u16, abi: u32) -> Vec<u8> {
        let mut file = vec![0; 0x200];
        file[..6].copy_from_slice(b"\x7FELF\x02\x01");
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(16, &2_u16.to_le_bytes());
        put(18, &machine.to_le_bytes());
        put(24, &USER_BASE.to_le_bytes());
        put(32, &64_u64.to_le_bytes());
        put(54, &56_u16.to_le_bytes());
        put(56, &2_u16.to_le_bytes());
        // PT_LOAD: lectura y ejecución.
        put(64, &1_u32.to_le_bytes());
        put(68, &5_u32.to_le_bytes());
        put(72, &0x100_u64.to_le_bytes());
        put(80, &USER_BASE.to_le_bytes());
        put(96, &16_u64.to_le_bytes());
        put(104, &16_u64.to_le_bytes());
        // PT_NOTE.
        put(120, &4_u32.to_le_bytes());
        put(128, &0x180_u64.to_le_bytes());
        put(152, &24_u64.to_le_bytes());
        for (i, word) in [7_u32, 4, 1].iter().enumerate() {
            put(0x180 + i * 4, &word.to_le_bytes());
        }
        put(0x18C, b"NanoOS\0\0");
        put(0x194, &abi.to_le_bytes());
        file
    }

    fn reason(file: &[u8]) -> Option<Reject> {
        check(file, MACHINE).err()
    }

    #[test]
    fn accepts_only_what_can_run_here() {
        let good = program(MACHINE, APP_ABI);
        assert_eq!(reason(&good), None);
        assert_eq!(reason(b"#!/bin/sh"), Some(Reject::Format));
        assert_eq!(
            reason(&program(elf::AARCH64, APP_ABI)),
            Some(Reject::Format)
        );
        assert_eq!(
            reason(&program(MACHINE, APP_ABI + 1)),
            Some(Reject::Abi(APP_ABI + 1))
        );
        assert_eq!(reason(&program(MACHINE, 0)), Some(Reject::Abi(0)));
        let broken = |at: usize, value: u8| {
            let mut file = good.clone();
            file[at] = value;
            reason(&file)
        };
        // Sin nota; escribible y ejecutable; entrada fuera; contenido cortado.
        assert_eq!(broken(120, 0), Some(Reject::NoAbi));
        assert_eq!(broken(68, 7), Some(Reject::Layout));
        assert_eq!(broken(24, 0xF0), Some(Reject::Layout));
        assert_eq!(broken(73, 0x70), Some(Reject::Layout));
        assert_eq!(reason(&good[..100]), Some(Reject::Format));
    }

    #[test]
    fn applications_get_few_calls_and_report_their_end() {
        assert!(allowed(call::WRITE) && allowed(call::EXIT));
        assert!(!allowed(call::DISPLAY_OPEN) && !allowed(call::COMMAND));
        let mut job = Job {
            pid: 1,
            name: "hello".into(),
            args: Vec::new(),
            caller: None,
            output: Vec::new(),
            status: Some(Exit::Code(3)),
        };
        let mut out = String::new();
        job.write(b"a\x1b[2J\r\n", &mut out, 100);
        job.report(&mut out);
        assert_eq!(out, "a?[2J\nhello: exit code 3\n");
        job.caller = Some(1);
        job.write(b"captured", &mut out, 4);
        assert_eq!(job.output, b"capt");
    }
}
