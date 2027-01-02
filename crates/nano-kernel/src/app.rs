//! Aplicaciones que se cargan desde un disco: qué ejecutables se admiten, qué
//! llamadas pueden hacer y cómo se anuncia su final. Cargar y ejecutar es de
//! cada plataforma.

use crate::apkg;
use crate::files::{Error, Failure, Files};
use crate::pager::Program;
use alloc::collections::VecDeque;
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::{LINE_BYTES, LIST_BYTES, call, error, tr};
pub use nano_pkg::exec::{MAX_IMAGE, Reject, check};

/// Lo que admite cada `WRITE`.
pub const WRITE_BYTES: usize = 256;
/// Lo más que se copia en una llamada de lectura.
const TRANSFER: usize = 1 << 20;

/// Una aplicación comprobada y lista para cargar.
pub struct Launch {
    pub name: String,
    pub args: Vec<u8>,
    pub program: Program,
    /// Declaró `files.read`. Un ejecutable suelto no declara nada.
    pub reads_files: bool,
    /// Declaró `files.write`.
    pub writes_files: bool,
    pub display: bool,
}

/// Lo que hace falta para lanzar `line`: nombre, argumentos y ejecutable ya
/// comprobado. Si no se puede, lo explica en `out`.
pub fn fetch(files: &mut Files, line: &[u8], machine: u16, out: &mut dyn Write) -> Option<Launch> {
    let mut parts = line.splitn(2, |&b| b == b' ');
    let name = core::str::from_utf8(parts.next()?).ok()?;
    let args = parts.next().unwrap_or_default().trim_ascii();
    if name == "nano" {
        return installed(files, args, out);
    }
    let Some((path, size)) = files.program(name) else {
        let text = tr!("Command not found", "Orden no encontrada");
        let _ = writeln!(out, "{} {text}: {name}", nano_abi::style::ERROR);
        return None;
    };
    let signed = match crate::manager::trusted(files, &path, size) {
        Ok(signed) => signed,
        Err(problem) => {
            let _ = writeln!(out, "{name}: {problem}");
            return None;
        }
    };
    match Program::open(files, path, 0, size, machine, signed) {
        Ok(program) => Some(Launch {
            name: name.into(),
            args: args.to_vec(),
            program,
            reads_files: false,
            writes_files: false,
            display: false,
        }),
        Err(reason) => {
            let _ = writeln!(out, "{name}: {reason}");
            None
        }
    }
}

/// `nano run <id> [argumentos]`: el programa de la versión más nueva.
fn installed(files: &mut Files, rest: &[u8], out: &mut dyn Write) -> Option<Launch> {
    let rest = rest.strip_prefix(b"run").unwrap_or_default().trim_ascii();
    let mut parts = rest.splitn(2, |&b| b == b' ');
    let id = core::str::from_utf8(parts.next()?).ok()?;
    let args = parts.next().unwrap_or_default().trim_ascii();
    let found = crate::manager::installed(files)
        .into_iter()
        .rfind(|a| a.id == id);
    let Some(found) = found else {
        let text = tr!("not installed", "no está instalada");
        let _ = writeln!(out, "{id}: {text}");
        return None;
    };
    // Comprobado entero por trozos; después se carga según se usa.
    let package = match crate::manager::scan(files, &found.path, Some(apkg::THIS)) {
        Ok(package) => package,
        Err(problem) => {
            let _ = writeln!(out, "{id}: {problem}");
            return None;
        }
    };
    let (offset, length) = package.program;
    let signed = files.verify.map(|_| (length, package.program_sum));
    let asks = |name| package.permissions.iter().any(|p| p == name);
    match Program::open(files, found.path, offset, length, apkg::THIS.1, signed) {
        Ok(program) => Some(Launch {
            name: id.into(),
            args: args.to_vec(),
            reads_files: asks(apkg::FILES_READ),
            writes_files: asks(apkg::FILES_WRITE),
            display: asks(apkg::DISPLAY),
            program,
        }),
        Err(reason) => {
            let _ = writeln!(out, "{id}: {reason}");
            None
        }
    }
}

/// Los búferes del proceso que usa una llamada de aplicación según sus
/// argumentos: el kernel los carga antes de copiar.
pub fn buffers(number: u64, [first, second, third]: [u64; 3]) -> [(u64, u64); 2] {
    let length = second & u64::from(u32::MAX);
    let other = match number {
        call::STAT => (third, 16),
        call::DISPLAY_OPEN => (first, 16),
        call::LIST => (third, LIST_BYTES as u64),
        call::READ_FILE..=call::MKDIR => (third, 24),
        _ => (0, 0),
    };
    let one = match number {
        call::WRITE | call::ARGS | call::READ_LINE => (first, second.min(64 * 1024)),
        call::STAT | call::LIST | call::READ_FILE..=call::MKDIR => {
            (first, length.min(nano_abi::PATH_BYTES as u64))
        }
        _ => (0, 0),
    };
    [one, other]
}

/// El búfer de datos que nombra la petición de una llamada de archivos.
pub fn data(request: &[u8; 24]) -> (u64, u64) {
    let word = |at: usize| u64::from_le_bytes(*request[at..].first_chunk().unwrap_or(&[0; 8]));
    (word(0), word(8).min(MAX_IMAGE))
}
/// Lo único que una aplicación puede pedir: ni pantalla, ni red, ni órdenes.
pub fn allowed(number: u64) -> bool {
    matches!(
        number,
        call::VERSION
            | call::EXIT
            | call::YIELD
            | call::WRITE
            | call::ARGS
            | call::READ_LINE
            | call::STAT
            | call::LIST
            | call::READ_FILE
            | call::WRITE_FILE
            | call::APPEND_FILE
            | call::REMOVE
            | call::MKDIR
            | call::MEMORY
            | call::CLOCK
            | call::SLEEP
            | call::DISPLAY_OPEN
            | call::INPUT_WAIT
            | call::INPUT_POLL
    )
}

/// La ruta que pide una aplicación: texto y absoluta.
fn absolute(path: &[u8]) -> Result<&str, u64> {
    core::str::from_utf8(path)
        .ok()
        .filter(|p| p.starts_with('/'))
        .ok_or(error::NOT_FOUND)
}

fn failed(failure: Failure) -> u64 {
    match failure {
        Failure::Fs(Error::Disk | Error::Corrupt) => error::IO,
        Failure::Fs(Error::Full) => error::FULL,
        Failure::Fs(Error::Exists) => error::EXISTS,
        Failure::Fs(Error::NotEmpty) => error::NOT_EMPTY,
        Failure::Fs(Error::Unsupported) => error::UNSUPPORTED,
        Failure::Denied | Failure::ReadOnlyRoot | Failure::Fs(Error::ReadOnly) => error::DENIED,
        Failure::TooBig => error::TOO_BIG,
        _ => error::NOT_FOUND,
    }
}

/// `STAT`: clase y tamaño.
pub fn stat(files: &mut Files, path: &[u8]) -> Result<[u8; 16], u64> {
    let (directory, size) = files.stat(absolute(path)?).map_err(failed)?;
    let mut answer = [0; 16];
    answer[..8].copy_from_slice(&u64::from(directory).to_le_bytes());
    answer[8..].copy_from_slice(&size.to_le_bytes());
    Ok(answer)
}

/// `LIST`: las entradas a partir de la número `skip` que quepan enteras.
pub fn list(files: &mut Files, path: &[u8], skip: usize) -> Result<Vec<u8>, u64> {
    let entries = files.entries(absolute(path)?).map_err(failed)?;
    let mut answer = String::new();
    let shown = entries.iter().filter(|e| e.name != "." && e.name != "..");
    for entry in shown.skip(skip) {
        let kind = if entry.directory { 'd' } else { 'f' };
        let name = entry.name.replace('\n', "?");
        let line = format!("{kind} {} {name}\n", entry.size);
        if answer.len() + line.len() > LIST_BYTES {
            break;
        }
        answer.push_str(&line);
    }
    Ok(answer.into_bytes())
}

/// Lo que una aplicación no escribe aunque su usuario pueda: cuentas y
/// permisos, aplicaciones instaladas y el arranque.
fn protected(full: &str) -> bool {
    // FAT no distingue mayúsculas y descarta puntos y espacios finales.
    let mut parts = full.split('/').filter(|p| !p.is_empty()).skip(1);
    let mut next = || parts.next().map(|p| p.trim_end_matches(TRAILING));
    let is = |part: Option<&str>, name: &str| part.is_some_and(|p| p.eq_ignore_ascii_case(name));
    let first = next();
    if is(first, "EFI") {
        return true;
    }
    let second = next();
    is(first, "N") && (is(second, "etc") || is(second, "nano") || is(second, "permissions"))
}

const TRAILING: fn(char) -> bool = |c| c == '.' || c == ' ';

/// Las llamadas que leen o cambian archivos. `request` son búfer, longitud y posición, y
/// `copy(dirección, datos, hacia_la_aplicación)` mueve la memoria del proceso.
/// Devuelve el resultado de la llamada.
pub fn transfer(
    files: &mut Files,
    job: &mut Job,
    number: u64,
    path: &[u8],
    request: &[u8],
    mut copy: impl FnMut(u64, &mut Vec<u8>, bool) -> bool,
) -> u64 {
    let mut words = request
        .as_chunks::<8>()
        .0
        .iter()
        .map(|w| w.iter().rev().fold(0, |v, &b| v << 8 | u64::from(b)));
    let mut word = || words.next().unwrap_or(0);
    let (address, length, offset) = (word(), word(), word());
    let writing = number != call::READ_FILE;
    let granted = if writing {
        job.writes_files
    } else {
        job.reads_files
    };
    if !granted {
        return error::DENIED;
    }
    let path = match absolute(path) {
        Ok(path) => path,
        Err(code) => return code,
    };
    if writing {
        let full = files.full(path);
        if protected(&full) || full.eq_ignore_ascii_case(&files.full(&job.program)) {
            return error::DENIED;
        }
        let done = |result: Result<(), Failure>| result.map_or_else(failed, |()| 0);
        match number {
            call::MKDIR => return done(files.mkdir(path)),
            call::REMOVE => {
                let removed = files.stat(path).and_then(|(folder, _)| match folder {
                    true => files.rmdir(path),
                    false => files.remove(path),
                });
                return done(removed);
            }
            _ => {}
        }
        let mut data = Vec::new();
        if length > MAX_IMAGE || data.try_reserve_exact(length as usize).is_err() {
            return error::TOO_BIG;
        }
        data.resize(length as usize, 0);
        if !copy(address, &mut data, false) {
            return error::BAD_ADDRESS;
        }
        return done(match number {
            call::APPEND_FILE => files.add(path, &data),
            _ => files.save(path, &data),
        });
    }
    // Del disco sale solo el trozo pedido; si es muy grande, por partes: la
    // aplicación sigue desde donde quedó.
    let wanted = usize::try_from(length).unwrap_or(usize::MAX).min(TRANSFER);
    let mut chunk = match files.part(path, offset, wanted) {
        Ok(chunk) => chunk,
        Err(failure) => return failed(failure),
    };
    let count = chunk.len();
    match copy(address, &mut chunk, true) {
        true => count as u64,
        false => error::BAD_ADDRESS,
    }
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
    pub reads_files: bool,
    pub writes_files: bool,
    pub display: bool,
    /// El archivo del que se está cargando: no lo puede cambiar.
    pub program: String,
    pub input: Input,
}

/// La línea que la aplicación espera de la consola.
#[derive(Default)]
pub struct Input {
    /// Está bloqueada en `READ_LINE`.
    pub waiting: bool,
    /// Tecleada y sin recoger; `None` dentro es Ctrl+D.
    pub ready: Option<Option<Vec<u8>>>,
    typed: Vec<u8>,
    after_return: bool,
    /// Tecleado mientras la aplicación hacía otra cosa.
    pub queue: VecDeque<u8>,
}

/// Lo que se guarda tecleado por adelantado.
const AHEAD: usize = 64 * 1024;

impl Input {
    /// Guarda una tecla llegada con la aplicación en marcha. `true` si es
    /// Ctrl+C: hay que pararla.
    pub fn receive(&mut self, byte: u8) -> bool {
        if byte == crate::input::key::INTERRUPT {
            return true;
        }
        if self.queue.len() < AHEAD {
            self.queue.push_back(byte);
        }
        false
    }

    /// Si espera una línea, la forma con lo tecleado. `true` si la completó.
    pub fn line(&mut self, console: &mut dyn Write) -> bool {
        while self.waiting {
            let Some(byte) = self.queue.pop_front() else {
                break;
            };
            if self.key(byte, console) {
                return true;
            }
        }
        false
    }

    /// Una tecla de la línea, con su eco. Devuelve si está completa.
    pub fn key(&mut self, byte: u8, console: &mut dyn Write) -> bool {
        let after_return = core::mem::replace(&mut self.after_return, byte == b'\r');
        match byte {
            b'\n' if after_return => return false,
            b'\r' | b'\n' => {
                let _ = console.write_char('\n');
                self.ready = Some(Some(core::mem::take(&mut self.typed)));
            }
            4 if self.typed.is_empty() => {
                let _ = console.write_char('\n');
                self.ready = Some(None);
            }
            8 | 127 => {
                if self.typed.pop().is_some() {
                    let _ = console.write_str("\u{8} \u{8}");
                }
                return false;
            }
            b' '..=b'~' if self.typed.len() < LINE_BYTES => {
                self.typed.push(byte);
                let _ = console.write_char(char::from(byte));
                return false;
            }
            _ => return false,
        }
        self.waiting = false;
        true
    }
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
    /// El estado con el que acabó, para `True`; 130, detenida.
    pub fn code(&self) -> u8 {
        match self.status {
            Some(Exit::Code(code)) => u8::try_from(code).unwrap_or(1),
            _ => 130,
        }
    }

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
    use crate::elf;
    use alloc::{string::String, vec};
    use nano_abi::{APP_ABI, user_base};

    const MACHINE: u16 = elf::RISCV;

    /// Un ELF mínimo: un segmento de código y la nota.
    pub(crate) fn program(machine: u16, abi: u32) -> Vec<u8> {
        let mut file = vec![0; 0x200];
        file[..6].copy_from_slice(b"\x7FELF\x02\x01");
        let base = user_base(machine == elf::X86_64);
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(16, &2_u16.to_le_bytes());
        put(18, &machine.to_le_bytes());
        put(24, &base.to_le_bytes());
        put(32, &64_u64.to_le_bytes());
        put(54, &56_u16.to_le_bytes());
        put(56, &2_u16.to_le_bytes());
        // PT_LOAD: lectura y ejecución.
        put(64, &1_u32.to_le_bytes());
        put(68, &5_u32.to_le_bytes());
        put(72, &0x100_u64.to_le_bytes());
        put(80, &base.to_le_bytes());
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
    fn edits_a_line_and_ends_input() {
        let (mut input, mut echo) = (Input::default(), String::new());
        for &byte in b"lx\x08s" {
            assert!(!input.key(byte, &mut echo));
        }
        assert!(input.key(b'\r', &mut echo));
        assert_eq!(input.ready.take(), Some(Some(b"ls".to_vec())));
        assert!(!input.key(b'\n', &mut echo), "CRLF es un solo final");
        assert!(input.key(4, &mut echo));
        assert_eq!(input.ready.take(), Some(None));

        // Por adelantado: se guarda, y Ctrl+C no espera a que se lea.
        input.ready = None;
        for &byte in b"one\rtwo\r" {
            assert!(!input.receive(byte));
        }
        assert!(!input.line(&mut echo), "no la espera");
        input.waiting = true;
        assert!(input.line(&mut echo));
        assert_eq!(input.ready.take(), Some(Some(b"one".to_vec())));
        assert!(input.receive(3));
        input.waiting = true;
        assert!(input.line(&mut echo));
        assert_eq!(input.ready.take(), Some(Some(b"two".to_vec())));
        assert_eq!(echo, "lx\u{8} \u{8}s\n\none\ntwo\n");
    }

    #[test]
    fn answers_about_files() {
        use crate::fat32::tests::format;
        let mut files = Files::new(vec![alloc::boxed::Box::new(format(0))]);
        files.save("/0/a.txt", b"hello").unwrap();
        files.mkdir("/0/docs").unwrap();
        assert_eq!(list(&mut files, b"/", 0).unwrap(), b"d 0 0\n");
        assert_eq!(
            list(&mut files, b"/0", 0).unwrap(),
            b"f 5 a.txt\nd 0 docs\n"
        );
        assert_eq!(list(&mut files, b"/0", 1).unwrap(), b"d 0 docs\n");
        assert_eq!(list(&mut files, b"/0", 2).unwrap(), b"");
        let file = stat(&mut files, b"/0/a.txt").unwrap();
        assert_eq!((file[0], file[8]), (0, 5));
        assert_eq!(stat(&mut files, b"/0/docs").unwrap()[0], 1);
        assert_eq!(stat(&mut files, b"/0/none"), Err(error::NOT_FOUND));
        assert_eq!(stat(&mut files, b"a.txt"), Err(error::NOT_FOUND));
    }

    #[test]
    fn reads_and_writes_files() {
        use crate::fat32::tests::format;
        let mut files = Files::new(vec![alloc::boxed::Box::new(format(0))]);
        let mut job = Job {
            pid: 1,
            name: "notes".into(),
            args: Vec::new(),
            caller: None,
            output: Vec::new(),
            status: None,
            reads_files: true,
            writes_files: false,
            display: false,
            program: String::new(),
            input: Input::default(),
        };
        // La «memoria del proceso»: las direcciones son posiciones en ella.
        let mut memory = *b"hello world.....";
        let mut run = |job: &mut Job, number, path: &str, at: u64, length: u64, from: u64| {
            let request: Vec<u8> = [at, length, from]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            let path = path.as_bytes();
            transfer(
                &mut files,
                job,
                number,
                path,
                &request,
                |at, data, write| {
                    let Some(part) = memory.get_mut(at as usize..at as usize + data.len()) else {
                        return false;
                    };
                    match write {
                        true => part.copy_from_slice(data),
                        false => data.copy_from_slice(part),
                    }
                    true
                },
            )
        };
        let (read, write) = (call::READ_FILE, call::WRITE_FILE);
        let file = "/0/a.txt";
        assert_eq!(run(&mut job, write, file, 0, 11, 0), error::DENIED);
        job.writes_files = true;
        assert_eq!(run(&mut job, write, file, 0, 11, 0), 0);
        assert_eq!(run(&mut job, read, file, 11, 5, 6), 5);
        assert_eq!(run(&mut job, read, file, 0, 16, 11), 0);
        assert_eq!(run(&mut job, read, file, 10, 16, 0), error::BAD_ADDRESS);
        assert_eq!(run(&mut job, write, file, 10, 16, 0), error::BAD_ADDRESS);
        for path in ["/0/EFI/x", "/0/n/ETC./passwd", "/0/N/nano/apps/x"] {
            assert_eq!(run(&mut job, write, path, 0, 1, 0), error::DENIED, "{path}");
        }
        for (number, path, length, wanted) in [
            (call::MKDIR, "/0/d", 0, 0),
            (call::MKDIR, "/0/d", 0, error::EXISTS),
            (call::APPEND_FILE, "/0/d/log", 5, 0),
            (call::APPEND_FILE, "/0/d/log", 6, 0),
            (call::REMOVE, "/0/d", 0, error::NOT_EMPTY),
            (call::REMOVE, "/0/N", 0, error::NOT_FOUND),
            (call::MKDIR, "/0/N/etc", 0, error::DENIED),
            (call::REMOVE, "/0/EFI", 0, error::DENIED),
        ] {
            assert_eq!(run(&mut job, number, path, 0, length, 0), wanted, "{path}");
        }
        assert_eq!(run(&mut job, read, "/0/d/log", 0, 16, 0), 11);
        assert_eq!(&memory[..11], b"hellohello ");
        assert_eq!(&memory[11..], b"world");
        assert_eq!(files.whole("/0/a.txt").unwrap(), b"hello world");
    }

    #[test]
    fn applications_get_few_calls_and_report_their_end() {
        assert!(allowed(call::WRITE) && allowed(call::EXIT));
        assert!(!allowed(call::NET_RECEIVE) && !allowed(call::COMMAND));
        let mut job = Job {
            pid: 1,
            name: "hello".into(),
            args: Vec::new(),
            caller: None,
            output: Vec::new(),
            status: Some(Exit::Code(3)),
            reads_files: false,
            writes_files: false,
            display: false,
            program: String::new(),
            input: Input::default(),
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
