//! Notas en un archivo de texto. `nano run nano.notes /0/notes/list buy bread`
//! añade una línea, creando la carpeta si falta; sin texto, solo enseña el
//! archivo, y con `-d` delante de la ruta la borra.
#![no_std]
#![no_main]

use nano_sdk::{ARGS_BYTES, Error, fs, print, println};

nano_sdk::entry!(main);

/// Lo más grande que admite: no hay memoria dinámica.
const LIMIT: usize = 8192;

fn add(path: &str, line: &str) -> Result<(), Error> {
    if let Some((folder, _)) = path.rsplit_once('/') {
        match fs::create_dir(folder) {
            // La raíz de un volumen ya existe y no se deja crear.
            Ok(()) | Err(Error::Exists | Error::Denied) => {}
            Err(error) => return Err(error),
        }
    }
    let mut text = [0; LIMIT];
    let end = line.len() + 1;
    let room = text.get_mut(..end).ok_or(Error::TooBig)?;
    room[..line.len()].copy_from_slice(line.as_bytes());
    room[line.len()] = b'\n';
    fs::append(path, room)
}

fn show(path: &str) -> Result<(), Error> {
    let mut text = [0; LIMIT];
    let mut length = 0;
    loop {
        match fs::read(path, length as u64, &mut text[length..])? {
            0 => break,
            count => length += count,
        }
    }
    print!("{}", core::str::from_utf8(&text[..length]).unwrap_or("?\n"));
    Ok(())
}

fn run(path: &str, line: &str) -> Result<(), Error> {
    if path == "-d" {
        return fs::remove(line);
    }
    if !line.is_empty() {
        add(path, line)?;
    }
    show(path)
}

fn main() -> u64 {
    let mut buffer = [0; ARGS_BYTES];
    let arguments = nano_sdk::args(&mut buffer).trim();
    let (path, line) = arguments.split_once(' ').unwrap_or((arguments, ""));
    if path.is_empty() {
        println!("usage: nano.notes <file> [text] | -d <path>");
        return 2;
    }
    match run(path, line.trim()) {
        Ok(()) => 0,
        Err(error) => {
            // Al borrar, la ruta es lo que sigue a `-d`.
            let subject = if path == "-d" { line.trim() } else { path };
            println!("{subject}: {error}");
            1
        }
    }
}
