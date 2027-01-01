//! `tar` sin compresión, en el formato ustar que entiende cualquier Linux.
//! Se lee y se escribe por trozos: nada tiene que caber en memoria.

use crate::commands::{Problem, join, make, on};
use crate::files::{Error, Failure, Files};
use alloc::{format, string::String, vec::Vec};
use nano_abi::tr;

const BLOCK: usize = 512;
const PIECE: usize = 1 << 20;

/// Lo que se va a escribir en el archivo, juntado por trozos.
struct Writer<'a> {
    path: &'a str,
    waiting: Vec<u8>,
}

impl Writer<'_> {
    fn put(&mut self, files: &mut Files, data: &[u8]) -> Result<(), Problem> {
        self.waiting.extend_from_slice(data);
        if self.waiting.len() >= PIECE {
            self.flush(files)?;
        }
        Ok(())
    }

    fn flush(&mut self, files: &mut Files) -> Result<(), Problem> {
        on(self.path, files.add(self.path, &self.waiting))?;
        self.waiting.clear();
        Ok(())
    }
}

/// Un número en octal o, si no cabe, en binario como hace GNU.
fn write_number(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    if value >> (3 * digits) == 0 {
        field[..digits].copy_from_slice(format!("{value:0digits$o}").as_bytes());
        return;
    }
    let bytes = value.to_be_bytes();
    let start = field.len() - bytes.len();
    field[start..].copy_from_slice(&bytes);
    field[0] |= 0x80;
}

fn read_number(field: &[u8]) -> u64 {
    if field[0] & 0x80 != 0 {
        return field[1..].iter().fold(0, |n, &b| n << 8 | u64::from(b));
    }
    let digits = field.iter().skip_while(|&&b| b == b' ');
    digits
        .take_while(|b| (b'0'..=b'7').contains(b))
        .fold(0, |n, &b| n * 8 + u64::from(b - b'0'))
}

fn checksum(header: &[u8]) -> u64 {
    let all = header.iter().enumerate();
    // La propia suma cuenta como espacios.
    all.map(|(at, &b)| match at {
        148..156 => u64::from(b' '),
        _ => u64::from(b),
    })
    .sum()
}

/// La cabecera de `name`; las carpetas llevan `/` al final.
fn header(name: &str, directory: bool, size: u64) -> Option<[u8; BLOCK]> {
    let mut header = [0; BLOCK];
    let bytes = name.as_bytes();
    // Un nombre largo se reparte entre `prefix` y `name` por una barra.
    let (prefix, rest) = match bytes.len() <= 100 {
        true => (&bytes[..0], bytes),
        false => {
            let cut = (0..bytes.len() - 1)
                .find(|&at| bytes[at] == b'/' && at <= 155 && bytes.len() - at - 1 <= 100)?;
            (&bytes[..cut], &bytes[cut + 1..])
        }
    };
    header[..rest.len()].copy_from_slice(rest);
    header[345..345 + prefix.len()].copy_from_slice(prefix);
    write_number(&mut header[100..108], if directory { 0o755 } else { 0o644 });
    write_number(&mut header[108..116], 0);
    write_number(&mut header[116..124], 0);
    write_number(&mut header[124..136], size);
    write_number(&mut header[136..148], 0);
    header[156] = if directory { b'5' } else { b'0' };
    header[257..265].copy_from_slice(b"ustar\x0000");
    let sum = checksum(&header);
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Some(header)
}

/// Mete `name`, que está en `path`, y lo que contenga.
fn pack(
    files: &mut Files,
    writer: &mut Writer,
    (path, name): (&str, &str),
    verbose: bool,
    out: &mut Vec<u8>,
) -> Result<(), Problem> {
    let (directory, size) = on(path, files.stat(path))?;
    // El propio archivo no se mete dentro de sí.
    let (this, archive) = (files.full(path), files.full(writer.path));
    if files.same(&this, &archive) {
        return Ok(());
    }
    let name = match directory && !name.is_empty() {
        true => format!("{}/", name.trim_end_matches('/')),
        false => name.into(),
    };
    if !name.is_empty() {
        let header = header(&name, directory, size)
            .ok_or_else(|| Problem::File(path.into(), Failure::Fs(Error::BadName)))?;
        writer.put(files, &header)?;
        if verbose {
            out.extend_from_slice(format!("{name}\n").as_bytes());
        }
    }
    if directory {
        for entry in on(path, files.entries(path))? {
            let inside = join(path, &entry.name);
            let below = match name.is_empty() {
                true => entry.name.clone(),
                false => join(&name, &entry.name),
            };
            pack(files, writer, (&inside, &below), verbose, out)?;
        }
        return Ok(());
    }
    let mut offset = 0;
    while offset < size {
        let piece = on(path, files.part(path, offset, PIECE))?;
        if piece.is_empty() {
            return on(path, Err(Failure::damaged()));
        }
        offset += piece.len() as u64;
        writer.put(files, &piece)?;
    }
    let padding = (BLOCK - (size % BLOCK as u64) as usize) % BLOCK;
    writer.put(files, &[0; BLOCK][..padding])
}

/// El nombre sin barra inicial; `None` si se saldría de la carpeta.
fn safe(name: &str) -> Option<&str> {
    let name = name.trim_start_matches('/');
    let outside = name.split('/').any(|part| part == "..");
    (!outside).then_some(name.trim_end_matches('/'))
}

fn text(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Copia `size` bytes del archivo, desde `offset`, a `target`.
fn unpack(
    files: &mut Files,
    archive: &str,
    mut offset: u64,
    size: u64,
    target: &str,
) -> Result<(), Problem> {
    let mut left = size;
    let mut first = true;
    while first || left > 0 {
        let wanted = left.min(PIECE as u64) as usize;
        let piece = match wanted {
            0 => Vec::new(),
            _ => on(archive, files.part(archive, offset, wanted))?,
        };
        if piece.len() != wanted {
            return on(archive, Err(Failure::damaged()));
        }
        match first {
            true => on(target, files.save(target, &piece))?,
            false => on(target, files.add(target, &piece))?,
        }
        first = false;
        left -= wanted as u64;
        offset += wanted as u64;
    }
    Ok(())
}

/// Lista (`write` falso) o extrae el archivo.
fn walk(
    files: &mut Files,
    archive: &str,
    folder: &str,
    write: bool,
    verbose: bool,
    out: &mut Vec<u8>,
) -> Result<(), Problem> {
    let (_, length) = on(archive, files.stat(archive))?;
    let mut offset = 0;
    // El nombre largo que GNU guarda antes de la cabecera.
    let mut long = None;
    while offset < length {
        let header = on(archive, files.part(archive, offset, BLOCK))?;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        if header.len() != BLOCK || read_number(&header[148..156]) != checksum(&header) {
            return on(archive, Err(Failure::damaged()));
        }
        offset += BLOCK as u64;
        let size = read_number(&header[124..136]);
        let end = size
            .checked_next_multiple_of(BLOCK as u64)
            .and_then(|whole| offset.checked_add(whole));
        let Some(end) = end.filter(|&end| end <= length) else {
            return on(archive, Err(Failure::damaged()));
        };
        let kind = header[156];
        if kind == b'L' && size < PIECE as u64 {
            let data = on(archive, files.part(archive, offset, size as usize))?;
            long = Some(text(&data));
            offset = end;
            continue;
        }
        // Las cabeceras pax solo añaden datos que aquí no se guardan.
        if kind == b'x' || kind == b'g' {
            offset = end;
            continue;
        }
        let name = long.take().unwrap_or_else(|| {
            let (name, prefix) = (text(&header[..100]), text(&header[345..500]));
            match header[257..263] == *b"ustar\0" && !prefix.is_empty() {
                true => join(&prefix, &name),
                false => name,
            }
        });
        let directory = kind == b'5' || name.ends_with('/');
        if verbose || !write {
            out.extend_from_slice(format!("{name}\n").as_bytes());
        }
        if write {
            let file = directory || kind == b'0' || kind == 0;
            match safe(&name).filter(|_| file) {
                Some("" | ".") => {}
                Some(inside) => {
                    let target = join(folder, inside);
                    let parent = match directory {
                        true => Some(target.as_str()),
                        false => target.rsplit_once('/').map(|p| p.0),
                    };
                    if let Some(parent) = parent {
                        on(parent, make(files, parent, true))?;
                    }
                    if !directory {
                        unpack(files, archive, offset, size, &target)?;
                    }
                }
                None => {
                    let skipped = tr!("skipped", "se omite");
                    out.extend_from_slice(format!("tar: {name}: {skipped}\n").as_bytes());
                    files.status = 1;
                }
            }
        }
        offset = end;
    }
    Ok(())
}

/// `tar -c|-x|-t [-v] -f archivo [-C carpeta] [ruta...]`, con o sin guion.
pub(crate) fn run(files: &mut Files, words: &[String], out: &mut Vec<u8>) -> Result<(), Problem> {
    let (mut action, mut verbose, mut archive) = (None, false, None);
    let mut folder = ".";
    let mut paths = Vec::new();
    let mut words = words.iter().map(String::as_str).enumerate();
    while let Some((at, word)) = words.next() {
        if word == "-C" {
            folder = words.next().ok_or(Problem::Usage)?.1;
            continue;
        }
        let letters = word.strip_prefix('-').or((at == 0).then_some(word));
        let Some(letters) = letters else {
            paths.push(word);
            continue;
        };
        for letter in letters.chars() {
            match letter {
                'c' | 'x' | 't' => action = Some(letter),
                'v' => verbose = true,
                'f' => archive = Some(words.next().ok_or(Problem::Usage)?.1),
                // Sin compresión: mejor decirlo que escribir otra cosa.
                _ => return Err(Problem::Usage),
            }
        }
    }
    let (Some(action), Some(archive)) = (action, archive) else {
        return Err(Problem::Usage);
    };
    match action {
        'c' if !paths.is_empty() => {
            // Que falte algo no debe dejar a medias un archivo que ya había.
            for path in &paths {
                let source = from(folder, path);
                on(&source, files.stat(&source))?;
            }
            on(archive, files.save(archive, b""))?;
            let mut writer = Writer {
                path: archive,
                waiting: Vec::new(),
            };
            for path in paths {
                let name = match safe(path) {
                    Some("." | "") => "",
                    Some(name) => name,
                    None => return Err(Problem::Usage),
                };
                pack(
                    files,
                    &mut writer,
                    (&from(folder, path), name),
                    verbose,
                    out,
                )?;
            }
            writer.put(files, &[0; 2 * BLOCK])?;
            writer.flush(files)
        }
        'x' => walk(files, archive, folder, true, verbose, out),
        't' => walk(files, archive, folder, false, verbose, out),
        _ => Err(Problem::Usage),
    }
}

/// `path` vista desde la carpeta de `-C`.
fn from(folder: &str, path: &str) -> String {
    match path.starts_with('/') || folder == "." {
        true => path.into(),
        false => join(folder, path),
    }
}
