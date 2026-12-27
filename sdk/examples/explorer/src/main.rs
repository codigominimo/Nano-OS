//! Explorador de archivos. `nano run nano.explorer /0` lista y termina; sin
//! argumentos pide órdenes.
#![no_std]
#![no_main]

use nano_sdk::{ARGS_BYTES, console, fs, print, println};

nano_sdk::entry!(main);

const HELP: &str = "ls [dir] | cd <dir> | info <name> | pwd | exit";

/// Una ruta absoluta en un búfer fijo.
struct Path {
    bytes: [u8; 512],
    length: usize,
}

impl Path {
    fn root() -> Self {
        let mut bytes = [0; 512];
        bytes[0] = b'/';
        Path { bytes, length: 1 }
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("/")
    }

    /// `to` desde aquí, sin `.` ni `..`. `None` si no cabe.
    fn join(&self, to: &str) -> Option<Path> {
        let mut path = Path::root();
        let base = if to.starts_with('/') { "" } else { self.text() };
        for part in base.split('/').chain(to.split('/')) {
            match part {
                "" | "." => {}
                ".." => {
                    let parent = path.text().rfind('/').unwrap_or(0);
                    path.length = parent.max(1);
                }
                _ => {
                    let slash = usize::from(path.length > 1);
                    let end = path.length + slash + part.len();
                    let room = path.bytes.get_mut(path.length..end)?;
                    room[0] = b'/';
                    room[slash..].copy_from_slice(part.as_bytes());
                    path.length = end;
                }
            }
        }
        Some(path)
    }
}

fn list(path: &str) -> u64 {
    let shown = fs::read_dir(path, |entry| match entry.is_dir {
        true => println!("{}/", entry.name),
        false => println!("{}  {}", entry.name, entry.size),
    });
    report(path, shown)
}

fn info(path: &str) -> u64 {
    let found = fs::metadata(path).map(|data| match data.is_dir {
        true => println!("{path}: directory"),
        false => println!("{path}: file, {} bytes", data.size),
    });
    report(path, found)
}

fn report(path: &str, result: Result<(), nano_sdk::Error>) -> u64 {
    match result {
        Ok(()) => 0,
        Err(error) => {
            println!("{path}: {error}");
            1
        }
    }
}

fn main() -> u64 {
    let mut buffer = [0; ARGS_BYTES];
    let start = nano_sdk::args(&mut buffer).trim();
    let mut here = Path::root();
    if !start.is_empty() {
        return match here.join(start) {
            Some(path) => list(path.text()),
            None => 2,
        };
    }
    println!("{HELP}");
    let mut line = [0; 512];
    loop {
        print!("explorer {}> ", here.text());
        let typed = match console::read_line(&mut line) {
            Ok(typed) => typed.trim(),
            Err(nano_sdk::Error::NoInput) => return 0,
            Err(error) => {
                println!("{error}");
                return 1;
            }
        };
        let (order, rest) = typed.split_once(' ').unwrap_or((typed, ""));
        let Some(path) = here.join(rest.trim()) else {
            println!("path too long");
            continue;
        };
        match order {
            "" => {}
            "exit" => return 0,
            "pwd" => println!("{}", here.text()),
            "ls" => {
                list(path.text());
            }
            "info" if !rest.is_empty() => {
                info(path.text());
            }
            "cd" => match fs::metadata(path.text()) {
                Ok(data) if data.is_dir => here = path,
                Ok(_) => println!("{}: not a directory", path.text()),
                Err(error) => println!("{}: {error}", path.text()),
            },
            _ => println!("{HELP}"),
        }
    }
}
