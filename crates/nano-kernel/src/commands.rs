//! Las órdenes de archivos como en Linux, con sus opciones, tuberías y
//! redirección: `cat notes | grep -i nano > found`.

use crate::files::{Error, Failure, Files};
use crate::perms;
use crate::system;
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;
use sha2::{Digest, Sha256};

/// Una palabra de la línea, o un operador sin comillas.
#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Pipe,
    Write,
    Append,
}

fn tokens(line: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut characters = line.chars().peekable();
    while let Some(c) = characters.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ' | '|' | '>') => {
                found.extend(word.take().map(Token::Word));
                match c {
                    '|' => found.push(Token::Pipe),
                    '>' if characters.next_if_eq(&'>').is_some() => found.push(Token::Append),
                    '>' => found.push(Token::Write),
                    _ => {}
                }
            }
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    found.extend(word.map(Token::Word));
    found
}

/// Por qué una orden no ha podido.
pub(crate) enum Problem {
    /// Sobre qué archivo.
    File(String, Failure),
    Usage,
}

pub(crate) fn on<T>(path: &str, result: Result<T, Failure>) -> Result<T, Problem> {
    result.map_err(|failure| Problem::File(path.into(), failure))
}

/// Las letras tras `-` y lo demás. `valued` se queda con la palabra siguiente.
struct Options<'a> {
    letters: String,
    number: Option<usize>,
    rest: Vec<&'a str>,
}

fn options<'a>(words: &'a [String], valued: Option<char>) -> Options<'a> {
    let mut found = Options {
        letters: String::new(),
        number: None,
        rest: Vec::new(),
    };
    let mut words = words.iter().map(String::as_str);
    let mut ended = false;
    while let Some(word) = words.next() {
        match word.strip_prefix('-').filter(|l| !l.is_empty() && !ended) {
            Some("-") => ended = true,
            Some(letters) if valued.is_some_and(|v| letters.starts_with(v)) => {
                let value = &letters[1..];
                let value = match value.is_empty() {
                    true => words.next().unwrap_or_default(),
                    false => value,
                };
                found.number = value.parse().ok();
            }
            // `head -3`.
            Some(letters) if valued.is_some() && letters.parse::<usize>().is_ok() => {
                found.number = letters.parse().ok();
            }
            Some(letters) => found.letters.push_str(letters),
            None => found.rest.push(word),
        }
    }
    found
}

impl Options<'_> {
    fn has(&self, letter: char) -> bool {
        self.letters.contains(letter)
    }
}

pub(crate) fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split_inclusive(|&b| b == b'\n')
}

/// Sin distinguir mayúsculas si `fold`.
fn contains(line: &[u8], text: &[u8], fold: bool) -> bool {
    text.is_empty()
        || line.windows(text.len()).any(|w| match fold {
            true => w.eq_ignore_ascii_case(text),
            false => w == text,
        })
}

/// El archivo que se nombra o, si no, lo que llega por la tubería.
fn source(
    files: &mut Files,
    path: Option<&str>,
    piped: Option<Vec<u8>>,
) -> Result<Vec<u8>, Problem> {
    match path {
        Some(path) => on(path, files.whole(path)),
        None => piped.ok_or(Problem::Usage),
    }
}

fn list(files: &mut Files, options: &Options, out: &mut Vec<u8>) -> Result<(), Problem> {
    let paths = match options.rest.is_empty() {
        true => alloc::vec!["."],
        false => options.rest.clone(),
    };
    for path in &paths {
        let (directory, size) = on(path, files.stat(path))?;
        let entries = match directory {
            true => on(path, files.entries(path))?,
            false => alloc::vec![crate::files::Entry {
                name: (*path).into(),
                directory: false,
                size,
            }],
        };
        if paths.len() > 1 {
            out.extend_from_slice(format!("{path}:\n").as_bytes());
        }
        let shown = entries
            .into_iter()
            .filter(|e| options.has('a') || !directory || !e.name.starts_with('.'));
        for entry in shown {
            let slash = if entry.directory { "/" } else { "" };
            let line = if options.has('l') {
                let inside = match directory {
                    true => join(path, &entry.name),
                    false => (*path).into(),
                };
                let full = files.full(&inside);
                let rights = perms::rights(files, &full, entry.directory);
                let mode = rights.text(entry.directory);
                let (owner, size, name) = (rights.owner, entry.size, &entry.name);
                format!("{mode} {owner:<8} {size:>10} {name}{slash}\n")
            } else if entry.directory {
                format!("{}/\n", entry.name)
            } else {
                format!("{}  {}\n", entry.name, entry.size)
            };
            out.extend_from_slice(line.as_bytes());
        }
    }
    Ok(())
}

/// Borra `path` y, si es carpeta, lo que contenga.
fn remove_tree(files: &mut Files, path: &str) -> Result<(), Failure> {
    if !files.stat(path)?.0 {
        return files.remove(path);
    }
    for entry in files.entries(path)? {
        remove_tree(files, &join(path, &entry.name))?;
    }
    files.rmdir(path)
}

/// Copia por trozos: el archivo no tiene que caber en memoria.
pub(crate) fn copy_file(files: &mut Files, from: &str, to: &str) -> Result<(), Failure> {
    const PIECE: usize = 1 << 20;
    let mut piece = files.part(from, 0, PIECE)?;
    files.save(to, &piece)?;
    let mut offset = piece.len() as u64;
    while piece.len() == PIECE {
        piece = files.part(from, offset, PIECE)?;
        if !piece.is_empty() {
            files.add(to, &piece)?;
        }
        offset += piece.len() as u64;
    }
    Ok(())
}

fn copy_tree(files: &mut Files, from: &str, to: &str) -> Result<(), Failure> {
    if !files.stat(from)?.0 {
        return copy_file(files, from, to);
    }
    if files.stat(to).is_err() {
        files.mkdir(to)?;
    }
    for entry in files.entries(from)? {
        copy_tree(files, &join(from, &entry.name), &join(to, &entry.name))?;
    }
    Ok(())
}

/// `cp` y `mv`: sobre una carpeta, dentro de ella.
fn transfer(
    files: &mut Files,
    from: &str,
    to: &str,
    recursive: bool,
    then_remove: bool,
) -> Result<(), Problem> {
    let (directory, _) = on(from, files.stat(from))?;
    if directory && !recursive {
        return Err(Problem::File(from.into(), Error::IsDirectory.into()));
    }
    let target = match files.stat(to) {
        Ok((true, _)) => {
            let full = files.full(from);
            join(to, full.rsplit('/').next().unwrap_or_default())
        }
        _ => to.into(),
    };
    let (source, destination) = (files.full(from), files.full(&target));
    // Copiar sobre sí mismo y luego borrar lo perdería.
    if files.same(&source, &destination) {
        return Ok(());
    }
    // Una carpeta no cabe dentro de sí misma.
    let inside = format!("{source}/");
    let start = destination.get(..inside.len());
    if directory && start.is_some_and(|start| files.same(start, &inside)) {
        return Err(Problem::Usage);
    }
    // Si no se podrá quitar, que no quede una copia.
    if then_remove {
        on(from, files.may_change(from))?;
    }
    on(&target, copy_tree(files, from, &target))?;
    match then_remove {
        true => {
            perms::moved(files, &source, Some(&destination));
            on(from, remove_tree(files, from))
        }
        false => Ok(()),
    }
}

/// `mkdir`; con `parents`, las que falten y sin quejarse de las que ya estén.
pub(crate) fn make(files: &mut Files, path: &str, parents: bool) -> Result<(), Failure> {
    if !parents {
        return files.mkdir(path);
    }
    let full = files.full(path);
    let ends: Vec<usize> = full
        .match_indices('/')
        .map(|m| m.0)
        .chain([full.len()])
        .collect();
    // La raíz y el volumen ya están.
    for &end in ends.iter().skip(2) {
        if files.stat(&full[..end]).is_err() {
            files.mkdir(&full[..end])?;
        }
    }
    Ok(())
}

/// Si `name` encaja en `pattern`, con los comodines `*` y `?`.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|at| matches(rest, &name[at..])),
        Some((&c, rest)) => name
            .split_first()
            .is_some_and(|(&n, name)| (c == b'?' || c == n) && matches(rest, name)),
    }
}

/// `path` y todo lo que contiene, con si es carpeta y su tamaño.
fn walk(
    files: &mut Files,
    path: &str,
    visit: &mut dyn FnMut(&str, bool, u64),
) -> Result<u64, Failure> {
    let (directory, size) = files.stat(path)?;
    let mut total = size;
    if directory {
        total = 0;
        for entry in files.entries(path)? {
            total += walk(files, &join(path, &entry.name), visit)?;
        }
    }
    visit(path, directory, total);
    Ok(total)
}

fn find(files: &mut Files, words: &[String], out: &mut Vec<u8>) -> Result<(), Problem> {
    let (path, words) = match words.split_first() {
        Some((first, rest)) if first != "-name" => (first.as_str(), rest),
        _ => (".", words),
    };
    let pattern = match words {
        [] => "*",
        [option, pattern] if option == "-name" => pattern,
        _ => return Err(Problem::Usage),
    };
    let mut found = Vec::new();
    let mut keep = |path: &str, _: bool, _: u64| {
        let name = path.rsplit('/').next().unwrap_or_default();
        if matches(pattern.as_bytes(), name.as_bytes()) {
            found.push(format!("{path}\n"));
        }
    };
    on(path, walk(files, path, &mut keep))?;
    // Cada carpeta, antes que lo suyo.
    found
        .iter()
        .rev()
        .for_each(|line| out.extend_from_slice(line.as_bytes()));
    Ok(())
}

/// Las líneas del registro que empiezan por `prefix`, sin él.
fn logged(prefix: &str, keep: &str, out: &mut Vec<u8>) {
    let log = system::messages();
    let found = log.lines().filter_map(|l| l.strip_prefix(prefix));
    for line in found.filter(|l| l.contains(keep)) {
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
}

/// Los controladores activos que no se han retirado.
fn modules(out: &mut Vec<u8>) {
    let log = system::messages();
    let found = log.lines().filter_map(|l| l.strip_prefix("NANO module."));
    for line in found.filter(|l| l.contains("=active")) {
        let name = line.split('=').next().unwrap_or_default();
        if !log.contains(&format!("NANO module.{name}=removed")) {
            out.extend_from_slice(line.as_bytes());
            out.push(b'\n');
        }
    }
}

fn hexdump(data: &[u8], out: &mut Vec<u8>) {
    for (row, bytes) in data.chunks(16).enumerate() {
        let mut hex = String::new();
        for (at, byte) in bytes.iter().enumerate() {
            let gap = if at == 8 { " " } else { "" };
            let _ = write!(hex, "{gap} {byte:02x}");
        }
        let text: String = bytes
            .iter()
            .map(|&b| match b {
                b' '..=b'~' => char::from(b),
                _ => '.',
            })
            .collect();
        let line = format!("{:08x} {hex:<49}  |{text}|\n", row * 16);
        out.extend_from_slice(line.as_bytes());
    }
    if !data.is_empty() {
        out.extend_from_slice(format!("{:08x}\n", data.len()).as_bytes());
    }
}

/// `chmod [-R] modo ruta...` y `chown [-R] usuario ruta...`.
fn rights(files: &mut Files, order: &str, words: &[String]) -> Result<(), Problem> {
    let recursive = words.first().is_some_and(|w| w == "-R");
    let words = &words[usize::from(recursive)..];
    let Some((value, paths)) = words.split_first().filter(|w| !w.1.is_empty()) else {
        return Err(Problem::Usage);
    };
    for path in paths {
        let mut all = alloc::vec![(files.full(path), on(path, files.stat(path))?.0)];
        if recursive && all[0].1 {
            let root = all.remove(0).0;
            let mut keep = |inside: &str, directory: bool, _: u64| {
                all.push((inside.into(), directory));
            };
            on(path, walk(files, &root, &mut keep))?;
        }
        for (full, directory) in all {
            let mut new = perms::rights(files, &full, directory);
            if order == "chmod" {
                // Como en Linux: el dueño o un administrador.
                if !files.admin && new.owner != files.user {
                    return on(path, Err(Failure::Denied));
                }
                new.mode = perms::parse_mode(value, new.mode).ok_or(Problem::Usage)?;
            } else {
                if !files.admin {
                    return on(path, Err(Failure::Denied));
                }
                if value != perms::ROOT && !crate::users::exists(files, value) {
                    return Err(Problem::Usage);
                }
                new.owner = value.clone();
            }
            on(path, perms::set(files, &full, directory, new))?;
        }
    }
    Ok(())
}

/// Una orden de la tubería. `piped` es lo que sacó la anterior.
fn one(
    files: &mut Files,
    words: &[String],
    piped: Option<Vec<u8>>,
    out: &mut Vec<u8>,
) -> Result<(), Problem> {
    let Some((order, words)) = words.split_first() else {
        return Err(Problem::Usage);
    };
    if order == "chmod" || order == "chown" {
        return rights(files, order, words);
    }
    if order == "find" {
        return find(files, words, out);
    }
    if order == "tar" {
        return crate::tar::run(files, words, out);
    }
    let valued = matches!(order.as_str(), "head" | "tail").then_some('n');
    let options = options(words, valued);
    let rest = &options.rest;
    match order.as_str() {
        "whoami" => out.extend_from_slice(format!("{}\n", files.user).as_bytes()),
        "id" => {
            let role = if crate::users::is_admin(files) {
                "admin"
            } else {
                "normal"
            };
            out.extend_from_slice(format!("user={} role={role}\n", files.user).as_bytes());
        }
        "pwd" => {
            let current = files.full(".");
            let current = if current.is_empty() { "/" } else { &current };
            out.extend_from_slice(format!("{current}\n").as_bytes());
        }
        "cd" => {
            let home = crate::users::home_of(files);
            let path = rest.first().copied().or(home.as_deref()).unwrap_or("/");
            on(path, files.change(path))?;
        }
        "df" | "lsblk" => {
            let mut text = String::new();
            files.df(&mut text);
            out.extend_from_slice(text.as_bytes());
        }
        "nano" => {
            let mut text = String::new();
            crate::manager::command(files, &words.join(" "), &mut text);
            out.extend_from_slice(text.as_bytes());
        }
        "ls" => list(files, &options, out)?,
        "man" => {
            let &[name] = rest.as_slice() else {
                return Err(Problem::Usage);
            };
            match crate::man::page(name) {
                Some(page) => out.extend_from_slice(page.as_bytes()),
                None => {
                    let none = tr!("no manual entry for", "no hay manual de");
                    out.extend_from_slice(format!("man: {none} {name}\n").as_bytes());
                    files.status = 1;
                }
            }
        }
        "sort" => {
            let mut data = Vec::new();
            for path in rest {
                data.extend(on(path, files.whole(path))?);
                // Dos archivos no deben pegar sus líneas.
                if !data.is_empty() && !data.ends_with(b"\n") {
                    data.push(b'\n');
                }
            }
            if rest.is_empty() {
                data = source(files, None, piped)?;
            }
            crate::textutils::sort(&data, |c| options.has(c), out);
        }
        "uniq" => {
            let data = source(files, rest.first().copied(), piped)?;
            crate::textutils::uniq(&data, |c| options.has(c), out);
        }
        "diff" => {
            let &[a, b] = rest.as_slice() else {
                return Err(Problem::Usage);
            };
            // `-` es lo que llega por la tubería.
            let mut piped = piped;
            let mut read = |path: &str| match path {
                "-" => piped.take().ok_or(Problem::Usage),
                _ => on(path, files.whole(path)),
            };
            let (old, new) = (read(a)?, read(b)?);
            if old != new {
                files.status = 1;
                if old.contains(&0) || new.contains(&0) || options.has('q') {
                    let text = tr!("files differ", "los archivos difieren");
                    out.extend_from_slice(format!("diff: {a} {b}: {text}\n").as_bytes());
                } else {
                    crate::textutils::diff((a, b), &old, &new, options.has('u'), out);
                }
            }
        }
        "dmesg" => out.extend_from_slice(system::messages().as_bytes()),
        // Los eventos de seguridad, solo para quien administra.
        "ausearch" if options.has('r') && crate::users::is_admin(files) => {
            let mut text = String::new();
            let _ = crate::audit::reset(files, &mut text);
            out.extend_from_slice(text.as_bytes());
        }
        "ausearch" if options.has('v') && crate::users::is_admin(files) => {
            let mut text = String::new();
            let _ = crate::audit::verify(files, &mut text);
            out.extend_from_slice(text.as_bytes());
        }
        "ausearch" if crate::users::is_admin(files) => {
            let mut text = String::new();
            let _ = crate::audit::LOG.report(&mut text);
            out.extend_from_slice(text.as_bytes());
        }
        "ausearch" => {
            let denied = tr!("permission denied", "permiso denegado");
            out.extend_from_slice(format!("ausearch: {denied}\n").as_bytes());
        }
        "lspci" => logged("NANO pci ", "", out),
        "lsusb" => logged("NANO usb.device=", "", out),
        "lshw" => out.extend_from_slice(crate::device::list(options.has('v')).as_bytes()),
        "lsmod" => modules(out),
        "date" => {
            let date = system::date().unwrap_or_else(|| tr!("no clock", "no hay reloj").into());
            out.extend_from_slice(format!("{date}\n").as_bytes());
        }
        "uptime" => out.extend_from_slice(format!("{}\n", system::uptime()).as_bytes()),
        "stat" if !rest.is_empty() => {
            for path in rest {
                let (directory, size) = on(path, files.stat(path))?;
                let kind = if directory {
                    "directory"
                } else {
                    "regular file"
                };
                let text = format!("  File: {path}\n  Size: {size}\n  Type: {kind}\n");
                out.extend_from_slice(text.as_bytes());
            }
        }
        "du" => {
            let path = rest.first().copied().unwrap_or(".");
            let summary = options.has('s');
            let mut found = Vec::new();
            let mut keep = |inside: &str, directory: bool, size: u64| {
                if inside == path || (directory && !summary) {
                    found.push(format!("{}\t{inside}\n", size.div_ceil(1024)));
                }
            };
            on(path, walk(files, path, &mut keep))?;
            found
                .iter()
                .for_each(|line| out.extend_from_slice(line.as_bytes()));
        }
        "hexdump" => hexdump(&source(files, rest.first().copied(), piped)?, out),
        "sha256sum" => {
            let mut sum = |data: &[u8], name: &str| {
                let mut line = String::new();
                for byte in Sha256::digest(data) {
                    let _ = write!(line, "{byte:02x}");
                }
                out.extend_from_slice(format!("{line}  {name}\n").as_bytes());
            };
            if rest.is_empty() {
                sum(&source(files, None, piped)?, "-");
            } else {
                for path in rest {
                    sum(&on(path, files.whole(path))?, path);
                }
            }
        }
        "echo" => {
            out.extend_from_slice(words.join(" ").as_bytes());
            out.push(b'\n');
        }
        "cat" | "less" if rest.is_empty() => out.extend(source(files, None, piped)?),
        "cat" | "less" => {
            for path in rest {
                out.extend(on(path, files.whole(path))?);
            }
        }
        "head" | "tail" => {
            let data = source(files, rest.first().copied(), piped)?;
            let wanted = options.number.unwrap_or(10);
            let skip = match order.as_str() {
                "head" => 0,
                _ => lines(&data).count().saturating_sub(wanted),
            };
            lines(&data)
                .skip(skip)
                .take(wanted)
                .for_each(|line| out.extend_from_slice(line));
        }
        "grep" => {
            let (text, path) = rest.split_first().ok_or(Problem::Usage)?;
            let data = source(files, path.first().copied(), piped)?;
            let mut matches = 0;
            for (number, line) in lines(&data).enumerate() {
                if contains(line, text.as_bytes(), options.has('i')) == options.has('v') {
                    continue;
                }
                matches += 1;
                if !options.has('c') {
                    if options.has('n') {
                        out.extend_from_slice(format!("{}:", number + 1).as_bytes());
                    }
                    out.extend_from_slice(line);
                    if !line.ends_with(b"\n") {
                        out.push(b'\n');
                    }
                }
            }
            if matches == 0 {
                files.status = 1;
            }
            if options.has('c') {
                out.extend_from_slice(format!("{matches}\n").as_bytes());
            }
        }
        "wc" => {
            let data = source(files, rest.first().copied(), piped)?;
            let counts = [
                ('l', data.iter().filter(|&&b| b == b'\n').count()),
                (
                    'w',
                    data.split(u8::is_ascii_whitespace)
                        .filter(|w| !w.is_empty())
                        .count(),
                ),
                ('c', data.len()),
            ];
            let chosen = counts
                .iter()
                .filter(|c| options.letters.is_empty() || options.has(c.0));
            let text: Vec<String> = chosen.map(|c| format!("{}", c.1)).collect();
            out.extend_from_slice(format!("{}\n", text.join(" ")).as_bytes());
        }
        "touch" if !rest.is_empty() => {
            for path in rest {
                if files.stat(path).is_err() {
                    on(path, files.save(path, b""))?;
                }
            }
        }
        "mkdir" if !rest.is_empty() => {
            for path in rest {
                on(path, make(files, path, options.has('p')))?;
            }
        }
        "rmdir" if !rest.is_empty() => {
            for path in rest {
                on(path, files.rmdir(path))?;
            }
        }
        "rm" if !rest.is_empty() => {
            let recursive = options.has('r') || options.has('R');
            for path in rest {
                if options.has('f') && files.stat(path).is_err() {
                    continue;
                }
                // Ni un volumen entero ni la raíz.
                if files.full(path).matches('/').count() < 2 {
                    return Err(Problem::File((*path).into(), Failure::ReadOnlyRoot));
                }
                match recursive {
                    true => on(path, remove_tree(files, path))?,
                    false => on(path, files.remove(path))?,
                }
            }
        }
        "cp" | "mv" => {
            let &[from, to] = rest.as_slice() else {
                return Err(Problem::Usage);
            };
            let moves = order == "mv";
            let recursive = moves || options.has('r') || options.has('R');
            transfer(files, from, to, recursive, moves)?;
        }
        _ => return Err(Problem::Usage),
    }
    Ok(())
}

/// Lo que se ve en pantalla: sin controles que muevan la terminal.
fn print(data: &[u8], out: &mut dyn Write) {
    for chunk in data.utf8_chunks() {
        for c in chunk.valid().chars().filter(|&c| c != '\r') {
            let shown = match c {
                '\n' | '\t' => c,
                c if c.is_control() => '.',
                c => c,
            };
            let _ = out.write_char(shown);
        }
        for _ in chunk.invalid() {
            let _ = out.write_char('.');
        }
    }
}

/// Ejecuta `line`: una o varias órdenes unidas por `|`.
pub fn run(files: &mut Files, line: &str, out: &mut dyn Write) {
    let mut stages: Vec<Vec<String>> = alloc::vec![Vec::new()];
    let mut target: Option<(bool, Option<String>)> = None;
    for token in tokens(line) {
        match (token, &mut target) {
            (Token::Word(word), Some((_, path @ None))) => *path = Some(word),
            (Token::Word(word), None) => stages
                .iter_mut()
                .rev()
                .take(1)
                .for_each(|s| s.push(word.clone())),
            (Token::Pipe, None) => stages.push(Vec::new()),
            (Token::Write, None) => target = Some((false, None)),
            (Token::Append, None) => target = Some((true, None)),
            _ => {
                files.status = 1;
                let _ = writeln!(out, "{}", tr!("syntax error", "error de sintaxis"));
                return;
            }
        }
    }
    let less = stages
        .last()
        .and_then(|s| s.first())
        .is_some_and(|o| o == "less");
    let mut piped = None;
    for words in &stages {
        let mut produced = Vec::new();
        let order = words.first().map_or("", String::as_str);
        if let Err(problem) = one(files, words, piped.take(), &mut produced) {
            files.status = 1;
            let _ = match problem {
                Problem::File(path, failure) => {
                    writeln!(out, "{order}: {path}: {}", failure.explain())
                }
                Problem::Usage => {
                    let usage = crate::shell::COMMANDS.iter().find(|c| c.0 == order);
                    let usage = usage.map_or(order, |c| c.1);
                    writeln!(out, "{}: {usage}", tr!("usage", "uso"))
                }
            };
            return;
        }
        piped = Some(produced);
    }
    let data = piped.unwrap_or_default();
    match target {
        Some((append, Some(path))) => {
            let saved = match append {
                true => files.add(&path, &data),
                false => files.save(&path, &data),
            };
            if let Err(failure) = saved {
                let _ = writeln!(out, "{path}: {}", failure.explain());
            }
        }
        Some((_, None)) => {
            let _ = writeln!(out, "{}", tr!("syntax error", "error de sintaxis"));
        }
        None if less => {
            let mut text = String::new();
            print(&data, &mut text);
            files.page(text);
        }
        None => print(&data, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fat32::tests::format;
    use alloc::boxed::Box;

    fn console() -> impl FnMut(&str) -> String {
        let mut files = Files::new(alloc::vec![Box::new(format(0))]);
        let mut run = move |line: &str| {
            let mut out = String::new();
            files.run(line.as_bytes(), &mut out);
            out
        };
        run("cd /0");
        run
    }

    #[test]
    fn filters_pipes_and_redirects() {
        let mut run = console();
        run("echo one > n");
        run("echo two >> n");
        run("echo 'three | > four' >> n");
        assert_eq!(run("cat n"), "one\ntwo\nthree | > four\n");
        assert_eq!(run("head -n 1 n"), "one\n");
        assert_eq!(run("tail -1 n"), "three | > four\n");
        assert_eq!(run("cat n | grep -n T"), "");
        assert_eq!(run("cat n | grep -in T"), "2:two\n3:three | > four\n");
        assert_eq!(run("grep -vc two n"), "2\n");
        assert_eq!(run("wc n"), "3 6 23\n");
        assert_eq!(run("cat n | grep o | wc -l > count"), "");
        assert_eq!(run("cat count"), "3\n");
        assert_eq!(run("cat | wc"), "usage: cat <file>...\n");
        assert_eq!(run("cat none"), "cat: none: no such file or directory\n");
    }

    #[test]
    fn inspects_files_and_the_system() {
        let mut run = console();
        run("mkdir -p d/in");
        run("echo abc > d/in/x.txt");
        assert_eq!(run("find d"), "d\nd/in\nd/in/x.txt\n");
        assert_eq!(run("find d -name '*.t?t'"), "d/in/x.txt\n");
        assert_eq!(run("du d"), "1\td/in\n1\td\n");
        assert_eq!(run("du -s d"), "1\td\n");
        assert!(run("stat d/in/x.txt").contains("Size: 4\n  Type: regular file"));
        assert!(run("sha256sum d/in/x.txt").starts_with("edeaaff3f1774ad2"));
        assert!(run("echo abc | hexdump").starts_with("00000000  61 62 63 0a "));
        crate::system::log("NANO pci 00:01.0 8086:1234\nNANO module.net=active x\n");
        assert!(run("lspci").contains("00:01.0 8086:1234\n"));
        assert!(run("lsmod").contains("net=active x\n"));
        crate::system::set_clock(86_400, 3_661);
        assert_eq!(run("date"), "Fri Jan  2 00:00:00 UTC 1970\n");
        assert_eq!(run("uptime"), "up 1:01:01\n");
    }

    #[test]
    fn enforces_permissions() {
        let mut files = Files::new(alloc::vec![Box::new(format(0))]);
        let mut run = |user: &str, line: &str| {
            files.user = user.into();
            files.admin = user == "user";
            let mut out = String::new();
            files.run(line.as_bytes(), &mut out);
            out
        };
        for line in [
            "mkdir -p /0/home/ana /0/home/bob /0/shared",
            "echo mine > /0/home/ana/diary",
            "echo all > /0/shared/news",
        ] {
            assert_eq!(run("user", line), "", "{line}");
        }
        let denied = |out: String| assert!(out.contains("permission denied"), "{out}");
        // Lo del sistema se lee, pero no se toca.
        assert_eq!(run("ana", "cat /0/shared/news"), "all\n");
        denied(run("ana", "echo x > /0/shared/news"));
        denied(run("ana", "rm /0/shared/news"));
        denied(run("ana", "mv /0/shared/news /0/home/ana/n"));
        assert_eq!(run("ana", "ls /0/home/ana"), "diary  5\n");
        // La carpeta de otro es privada, se escriba como se escriba.
        denied(run("bob", "cat /0/home/ana/diary"));
        denied(run("bob", "cat /0/HOME/Ana./diary"));
        denied(run("bob", "ls /0/home/ana"));
        denied(run("bob", "cd /0/home/ana"));
        denied(run("bob", "chmod 777 /0/home/ana"));
        denied(run("bob", "chown bob /0/shared/news"));
        // Su dueña la abre.
        assert_eq!(run("ana", "chmod o+rx /0/home/ana"), "");
        assert_eq!(run("bob", "cat /0/home/ana/diary"), "mine\n");
        assert_eq!(run("ana", "chmod 600 /0/home/ana/diary"), "");
        denied(run("bob", "cat /0/home/ana/diary"));
        // Lo anotado sigue al archivo y no lo lee cualquiera.
        assert_eq!(run("ana", "mv /0/home/ana/diary /0/home/ana/book"), "");
        denied(run("bob", "cat /0/home/ana/book"));
        assert!(run("ana", "ls -l /0/home/ana/book").starts_with("-rw------- ana "));
        denied(run("bob", "cat /0/etc/permissions"));
        // En una carpeta abierta, lo creado es de quien lo crea.
        assert_eq!(run("user", "chmod 777 /0/shared"), "");
        assert_eq!(run("bob", "echo hi > /0/shared/bobs"), "");
        assert!(run("bob", "ls -l /0/shared/bobs").starts_with("-rw-r--r-- bob "));
        denied(run("ana", "echo x > /0/shared/bobs"));
    }

    #[test]
    fn sorts_and_compares() {
        let mut run = console();
        for word in ["pear", "10", "apple", "9", "apple"] {
            run(&format!("echo {word} >> n"));
        }
        assert_eq!(run("sort n"), "10\n9\napple\napple\npear\n");
        assert_eq!(run("sort -n n | tail -2"), "9\n10\n");
        assert_eq!(run("sort -ur n"), "pear\napple\n9\n10\n");
        assert_eq!(run("sort n | uniq -c | grep apple"), "      2 apple\n");
        assert_eq!(run("sort n | uniq -d"), "apple\n");
        run("echo a > old");
        run("echo b >> old");
        run("echo c >> old");
        run("echo a > new");
        run("echo B >> new");
        run("echo c >> new");
        run("echo d >> new");
        assert_eq!(run("diff old old"), "");
        assert_eq!(run("diff old new"), "2c2\n< b\n---\n> B\n3a4\n> d\n");
        assert_eq!(run("diff new old"), "2c2\n< B\n---\n> b\n4d3\n< d\n");
        assert_eq!(
            run("diff -u old new"),
            "--- old\n+++ new\n@@ -1,3 +1,4 @@\n a\n-b\n+B\n c\n+d\n"
        );
        assert_eq!(
            run("cat new | diff -q old -"),
            "diff: old -: files differ\n"
        );
        for word in ["-2", "-10", "1.5", "007", "x", "1.25"] {
            run(&format!("echo {word} >> m"));
        }
        assert_eq!(run("sort -n m"), "-10\n-2\nx\n1.25\n1.5\n007\n");
        assert!(run("man sort").contains("sort [-r]"));
        assert_eq!(run("man none"), "man: no manual entry for none\n");
    }

    #[test]
    fn packs_and_unpacks() {
        let mut run = console();
        let long = "n".repeat(60);
        run(&format!("mkdir -p d/{long} d/empty out"));
        run(&format!("echo deep > d/{long}/{long}"));
        run("echo top > d/top");
        assert_eq!(run("tar -cf a.tar d"), "");
        let list = run("tar tf a.tar");
        assert!(
            list.contains("d/top\n") && list.contains("d/empty/\n"),
            "{list}"
        );
        assert_eq!(run("tar -xf a.tar -C out"), "");
        assert_eq!(run(&format!("cat out/d/{long}/{long}")), "deep\n");
        assert_eq!(run("cat out/d/top"), "top\n");
        assert_eq!(run("ls out/d/empty"), "");
        // Lo que falta no estropea el que había; lo que no es un tar, se dice.
        assert!(run("tar -cf a.tar none").contains("no such file"));
        assert_eq!(run("tar -tf a.tar"), list);
        assert!(run("tar -tf d/top").contains("damaged"));
        assert!(run("tar -czf b.tar d").starts_with("usage: tar"));
    }

    #[test]
    fn works_on_folders() {
        let mut run = console();
        assert_eq!(run("mkdir -p a/b/c"), "");
        assert_eq!(run("mkdir -p a/b/c"), "");
        run("echo x > a/b/c/file");
        run("echo y > a/.hidden");
        assert_eq!(run("ls a"), "b/\n");
        assert!(run("ls -a a").contains(".hidden  2\n"));
        assert_eq!(
            run("ls -l a/b/c/file"),
            "-rw-r--r-- root              2 a/b/c/file\n"
        );
        assert_eq!(run("cp a copy"), "cp: a: is a directory\n");
        assert_eq!(run("cp -r a copy"), "");
        assert_eq!(run("cat copy/b/c/file"), "x\n");
        assert_eq!(run("cp -r a a/b"), "usage: cp [-r] <from> <to>\n");
        assert_eq!(run("cp copy/b/c/file a"), "");
        assert_eq!(run("cat a/file"), "x\n");
        assert!(run("rmdir a").contains("not empty"));
        assert!(run("rm a").contains("is a directory"));
        assert_eq!(run("mv copy moved"), "");
        assert_eq!(run("rm -r a moved"), "");
        assert_eq!(run("ls"), "");
        assert!(run("rm -r /0").contains("read-only"));
        assert_eq!(run("rm -f none"), "");
    }
}
