//! La consola del sistema instalado, igual en todas las arquitecturas. Recibe
//! un byte cada vez, así que no bloquea; lo que hay que hacer lo devuelve para
//! que lo ejecute la plataforma. Vive en el kernel: sirve aunque los programas
//! fallen.
//!
//! La línea se edita como en Linux: flechas, Inicio, Fin, Supr, historial,
//! Tab, Ctrl+C, Ctrl+U y Ctrl+L. Las teclas llegan como secuencias ANSI (puerto
//! serie) o como sus controles equivalentes (teclado, ver [`crate::input`]).

use crate::files::Files;
use crate::input::{self, Layout, key};
use crate::script::{self, Join, Variables};
use crate::users::{self, Ask};
use alloc::collections::VecDeque;
use alloc::{string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::{LINE_BYTES, style, tr};

/// El nombre del equipo en el prompt.
const HOST: &str = "nanoos";

/// `usuario@nanoos:carpeta$ `, con `~` para la carpeta propia.
fn prompt_text(files: &mut Files) -> String {
    let mut path = files.full(".");
    if let Some(home) = users::home_of(files)
        && let Some(rest) = path.strip_prefix(home.as_str())
        && (rest.is_empty() || rest.starts_with('/'))
    {
        path = alloc::format!("~{rest}");
    }
    if path.is_empty() {
        path.push('/');
    }
    let user = &files.user;
    let (green, bold, blue, reset) = (style::GREEN, style::BOLD, style::BLUE, style::RESET);
    alloc::format!("{green}{user}{reset}{bold}@{HOST}{reset}:{blue}{path}{reset}$ ")
}
const HISTORY: usize = 100;
/// Líneas por página de `less`.
const PAGE: usize = 20;
const MORE: &str = "--More--";
const CLEAR: &str = "\x1b[2J\x1b[H";
/// Lo más que ejecuta una línea: un script que se llama a sí mismo se acaba.
const MOST: usize = 10_000;

/// Cada orden y cómo se usa.
pub const COMMANDS: &[(&str, &str)] = &[
    ("adduser", "adduser [--admin] <name>"),
    ("ausearch", "ausearch [-v|-r]"),
    ("cat", "cat <file>..."),
    ("cd", "cd [dir]"),
    ("chmod", "chmod [-R] <mode> <path>..."),
    ("chown", "chown [-R] <user> <path>..."),
    ("clear", "clear"),
    ("cp", "cp [-r] <from> <to>"),
    ("date", "date"),
    ("deluser", "deluser <name>"),
    ("df", "df"),
    ("dmesg", "dmesg"),
    ("du", "du [-s] [path]"),
    ("echo", "echo <text> [> file | >> file]"),
    ("edit", "edit <file>"),
    ("exit", "exit"),
    ("setup-nano", "setup-nano"),
    ("find", "find [dir] [-name pattern]"),
    ("free", "free"),
    ("grep", "grep [-i] [-v] [-n] [-c] <text> [file]"),
    ("head", "head [-n lines] [file]"),
    ("help", "help [command]"),
    ("hexdump", "hexdump [file]"),
    ("history", "history"),
    ("id", "id"),
    ("ip", "ip [addr]"),
    ("less", "less [file]"),
    ("ls", "ls [-l] [-a] [path]..."),
    ("logout", "logout"),
    ("lsblk", "lsblk"),
    ("lshw", "lshw [-v]"),
    ("lsmod", "lsmod"),
    ("lspci", "lspci"),
    ("lsusb", "lsusb"),
    ("mkdir", "mkdir [-p] <dir>..."),
    ("mv", "mv <from> <to>"),
    ("nslookup", "nslookup <host>"),
    ("passwd", "passwd [name]"),
    ("vault", "vault list | get <name> | set <name> | rm <name>"),
    ("ping", "ping [-c count] <host>"),
    (
        "nano",
        "nano install <file.nano> | list | run <id> | remove <id>",
    ),
    ("poweroff", "poweroff"),
    ("ps", "ps"),
    ("pwd", "pwd"),
    ("reboot", "reboot"),
    ("rm", "rm [-r] [-f] <path>..."),
    ("rmdir", "rmdir <dir>..."),
    ("rmmod", "rmmod <module>"),
    ("sha256sum", "sha256sum [file]..."),
    ("loadkeys", "loadkeys [es|us]"),
    ("kill", "kill <pid>"),
    ("systemctl", "systemctl [status|start|stop|restart <name>]"),
    ("sh", "sh <file> [args]"),
    ("stat", "stat <path>..."),
    ("su", "su [name]"),
    ("tail", "tail [-n lines] [file]"),
    ("touch", "touch <file>..."),
    ("uname", "uname"),
    ("uptime", "uptime"),
    ("diff", "diff [-u] [-q] <file> <file>"),
    ("man", "man <command>"),
    ("sort", "sort [-r] [-n] [-u] [-f] [file]..."),
    ("tar", "tar -c|-x|-t [-v] -f <archive> [-C dir] [path]..."),
    ("uniq", "uniq [-c] [-d] [-u] [-i] [file]"),
    ("wc", "wc [-l] [-w] [-c] [file]"),
    ("whoami", "whoami"),
    ("wget", "wget [-O file|-] http://host[:port]/path"),
];

/// Las que ejecuta [`Files::run`].
const FILE: &[&[u8]] = &[
    b"ausearch",
    b"cat",
    b"cd",
    b"cp",
    b"df",
    b"echo",
    b"grep",
    b"head",
    b"less",
    b"ls",
    b"lsblk",
    b"lshw",
    b"mkdir",
    b"mv",
    b"pwd",
    b"rm",
    b"rmdir",
    b"tail",
    b"touch",
    b"wc",
    b"diff",
    b"man",
    b"sort",
    b"tar",
    b"uniq",
    b"date",
    b"dmesg",
    b"du",
    b"find",
    b"hexdump",
    b"lsmod",
    b"lspci",
    b"lsusb",
    b"sha256sum",
    b"stat",
    b"uptime",
    b"whoami",
    b"id",
    b"chmod",
    b"chown",
];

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
    /// `kill` o `systemctl`, entera: ver [`crate::services`].
    Service(Line),
    /// Instalar desde la sesión live.
    Setup,
    /// Una orden de red, entera: la ejecuta [crate::network_command].
    Network(Line),
    /// Retirar un controlador cargado.
    Remove(Line),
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
    /// Dónde está el cursor en `line`.
    at: usize,
    history: Vec<Vec<u8>>,
    /// La entrada del historial que se ve; `history.len()` es la línea nueva.
    seen: usize,
    draft: Vec<u8>,
    /// Lo leído de una secuencia ANSI a medias.
    escape: Vec<u8>,
    /// Lo que `less` aún no ha enseñado.
    pages: VecDeque<String>,
    /// Lo que se está preguntando, en vez de leer una orden.
    asking: Option<Ask>,
    /// El editor, mientras está abierto: el teclado es suyo.
    editing: Option<crate::editor::Editor>,
    /// Los usuarios de antes de cada `su`.
    previous: Vec<String>,
    started: bool,
    /// Órdenes que faltan de la línea o del script.
    queue: VecDeque<(Join, String)>,
    variables: Variables,
    /// Cuántas se han ejecutado desde la última línea tecleada.
    ran: usize,
    partial: Vec<u8>,
    /// Ya se ha leído el teclado guardado.
    keyboard_read: bool,
    /// El prompt de la línea en curso.
    shown: String,
}

fn back(out: &mut impl Write, count: usize) {
    for _ in 0..count {
        let _ = out.write_char('\x08');
    }
}

fn show(out: &mut impl Write, bytes: &[u8]) {
    let _ = out.write_str(&String::from_utf8_lossy(bytes));
}

/// Cuántos signos hay: los bytes que no continúan uno.
pub(crate) fn signs(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| !continues(b)).count()
}

pub(crate) fn continues(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

/// Dónde empieza el signo anterior a `at` y dónde el siguiente.
pub(crate) fn before(line: &[u8], at: usize) -> usize {
    let found = line[..at].iter().rposition(|&b| !continues(b));
    found.unwrap_or(0)
}

pub(crate) fn after(line: &[u8], at: usize) -> usize {
    let next = line.iter().skip(at + 1).position(|&b| !continues(b));
    next.map_or(line.len(), |n| at + 1 + n)
}

impl Shell {
    /// Una línea nueva o, con `less` a medias, la página siguiente.
    pub fn prompt(&mut self, out: &mut impl Write, files: &mut Files) {
        if !core::mem::replace(&mut self.keyboard_read, true) {
            load_keys(files);
        }
        if let Some(editor) = &mut self.editing {
            editor.draw(out);
            return;
        }
        if let Some(text) = files.take_page() {
            self.pages = text.lines().map(String::from).collect();
        }
        self.line.clear();
        self.at = 0;
        self.seen = self.history.len();
        if !core::mem::replace(&mut self.started, true) && users::protected(files) {
            self.asking = Some(Ask::Login);
        }
        if let Some(ask) = &self.asking {
            let _ = out.write_str(ask.prompt());
            return;
        }
        self.shown = prompt_text(files);
        if !self.pages.is_empty() {
            for line in self.pages.drain(..self.pages.len().min(PAGE)) {
                let _ = writeln!(out, "{line}");
            }
            if !self.pages.is_empty() {
                let _ = out.write_str(MORE);
                return;
            }
        }
        let _ = out.write_str(&self.shown);
    }

    /// Un byte de la respuesta a una pregunta.
    fn reply(&mut self, byte: u8, out: &mut impl Write, files: &mut Files) -> Option<Command> {
        let hidden = self.asking.as_ref().map(Ask::hidden)?;
        match byte {
            b'\r' | b'\n' => {
                let _ = out.write_str("\n");
                let text = String::from_utf8_lossy(&self.line).into_owned();
                self.line.clear();
                self.at = 0;
                if let Some(ask) = self.asking.take() {
                    self.asking = ask.answer(&text, files, &mut self.previous, out);
                }
                return self.resume(out, files);
            }
            8 | 127 => {
                let had = !self.line.is_empty();
                self.line.truncate(before(&self.line, self.line.len()));
                if had && !hidden {
                    let _ = out.write_str("\x08 \x08");
                }
            }
            key::INTERRUPT => {
                let _ = out.write_str("^C\n");
                self.queue.clear();
                // Sin identificarse no se sale de la pregunta.
                self.asking = match self.asking {
                    Some(Ask::LoginPassword(_) | Ask::Login) => Some(Ask::Login),
                    _ => None,
                };
                self.prompt(out, files);
            }
            b' '..=b'~' if self.line.len() < LINE_BYTES => {
                self.line.push(byte);
                if !hidden {
                    let _ = out.write_char(char::from(byte));
                }
            }
            0x80.. => {
                if let Some(sign) = self.sign(byte)
                    && self.line.len() + sign.len() <= LINE_BYTES
                {
                    if !hidden {
                        show(out, &sign);
                    }
                    self.line.extend(sign);
                }
            }
            _ => {}
        }
        None
    }

    fn move_to(&mut self, to: usize, out: &mut impl Write) {
        match to < self.at {
            true => back(out, signs(&self.line[to..self.at])),
            false => show(out, &self.line[self.at..to]),
        }
        self.at = to;
    }

    /// Vuelve a dibujar desde el cursor; `gone` signos sobran al final.
    fn rest(&self, gone: usize, out: &mut impl Write) {
        show(out, &self.line[self.at..]);
        for _ in 0..gone {
            let _ = out.write_char(' ');
        }
        back(out, signs(&self.line[self.at..]) + gone);
    }

    fn replace(&mut self, line: Vec<u8>, out: &mut impl Write) {
        self.move_to(0, out);
        let gone = signs(&self.line).saturating_sub(signs(&line));
        self.line = line;
        self.rest(gone, out);
        self.move_to(self.line.len(), out);
    }

    /// `sign`, un signo entero en UTF-8.
    fn insert(&mut self, sign: &[u8], out: &mut impl Write) {
        if self.line.len() + sign.len() > LINE_BYTES {
            return;
        }
        self.line.splice(self.at..self.at, sign.iter().copied());
        show(out, sign);
        self.at += sign.len();
        self.rest(0, out);
    }

    /// Junta los bytes de un signo que no es ASCII.
    fn sign(&mut self, byte: u8) -> Option<Vec<u8>> {
        if byte >= 0xC0 {
            self.partial.clear();
        }
        self.partial.push(byte);
        match core::str::from_utf8(&self.partial) {
            // Los controles C1 no se escriben.
            Ok(text) if text.chars().all(|c| !c.is_control()) => {
                Some(core::mem::take(&mut self.partial))
            }
            Err(problem) if problem.error_len().is_none() => None,
            _ => {
                self.partial.clear();
                None
            }
        }
    }

    fn delete(&mut self, out: &mut impl Write) {
        if self.at < self.line.len() {
            self.line.drain(self.at..after(&self.line, self.at));
            self.rest(1, out);
        }
    }

    fn browse(&mut self, older: bool, out: &mut impl Write) {
        let to = match older {
            true => self.seen.checked_sub(1),
            false => Some(self.seen + 1).filter(|&n| n <= self.history.len()),
        };
        let Some(to) = to else { return };
        if self.seen == self.history.len() {
            self.draft = self.line.clone();
        }
        self.seen = to;
        let line = self.history.get(to).unwrap_or(&self.draft).clone();
        self.replace(line, out);
    }

    /// Completa la palabra que hay antes del cursor: una orden al principio de
    /// la línea; si no, una ruta.
    fn complete(&mut self, out: &mut impl Write, files: &mut Files) {
        let before = &self.line[..self.at];
        let start = before.iter().rposition(|&b| b == b' ').map_or(0, |n| n + 1);
        let word = String::from_utf8_lossy(&before[start..]).into_owned();
        let command = before[..start].trim_ascii().is_empty() && !word.contains('/');
        let (typed, found) = match command {
            true => {
                let names = COMMANDS.iter().map(|c| c.0);
                let names = names.filter(|n| n.starts_with(&word));
                (word.len(), names.map(|n| alloc::format!("{n} ")).collect())
            }
            false => files.complete(&word),
        };
        let found: Vec<String> = found;
        let Some(first) = found.first() else { return };
        let common = found.iter().fold(first.len(), |length, name| {
            let same = first.bytes().zip(name.bytes()).take_while(|(a, b)| a == b);
            length.min(same.count())
        });
        if common > typed {
            // Lo común puede acabar a mitad de un signo.
            let mut end = common;
            while !first.is_char_boundary(end) {
                end -= 1;
            }
            if end > typed {
                self.insert(&first.as_bytes()[typed..end], out);
            }
        } else if found.len() > 1 {
            let _ = out.write_str("\n");
            for name in &found {
                let _ = write!(out, "{}  ", name.trim_end());
            }
            let _ = write!(out, "\n{}", self.shown);
            show(out, &self.line);
            back(out, self.line.len() - self.at);
        }
    }

    /// Lo que sigue a `ESC`. Devuelve el control que equivale a la secuencia.
    fn sequence(&mut self, byte: u8) -> Option<u8> {
        match (self.escape.len(), byte) {
            (1, b'[' | b'O') | (2.., b'0'..=b'9' | b';') if self.escape.len() < 8 => {
                self.escape.push(byte);
                None
            }
            // `ESC` suelto: lo que sigue es una tecla cualquiera.
            (1, _) => {
                self.escape.clear();
                Some(byte)
            }
            _ => {
                let parameter = self.escape.get(2..).unwrap_or_default().to_vec();
                self.escape.clear();
                match (byte, parameter.first()) {
                    (b'A', _) => Some(key::UP),
                    (b'B', _) => Some(key::DOWN),
                    (b'C', _) => Some(key::RIGHT),
                    (b'D', _) => Some(key::LEFT),
                    (b'H', _) | (b'~', Some(b'1' | b'7')) => Some(key::HOME),
                    (b'F', _) | (b'~', Some(b'4' | b'8')) => Some(key::END),
                    (b'~', Some(b'3')) => Some(key::DELETE),
                    _ => None,
                }
            }
        }
    }

    /// `edit <archivo>`: abre el editor.
    fn edit(
        &mut self,
        path: Option<&str>,
        extra: Option<&str>,
        out: &mut impl Write,
        files: &mut Files,
    ) {
        let (Some(path), None) = (path, extra) else {
            let _ = writeln!(out, "{}: edit <file>", tr!("usage", "uso"));
            return;
        };
        match crate::editor::Editor::open(files, path) {
            Ok(editor) => self.editing = Some(editor),
            Err(problem) => {
                let _ = writeln!(out, "edit: {path}: {problem}");
            }
        }
    }

    /// Un byte tecleado. Devuelve la orden al completar su línea; tras
    /// ejecutarla hay que volver a llamar a [`Self::prompt`].
    pub fn feed(&mut self, byte: u8, out: &mut impl Write, files: &mut Files) -> Option<Command> {
        if !self.pages.is_empty() {
            let _ = write!(out, "\r{:1$}\r", "", MORE.len());
            if matches!(byte, b'q' | key::INTERRUPT) {
                self.pages.clear();
            }
            return self.resume(out, files);
        }
        if self.asking.is_some() {
            return self.reply(byte, out, files);
        }
        let byte = match self.escape.is_empty() {
            true => byte,
            false => self.sequence(byte)?,
        };
        if self.editing.is_some() && byte >= 0x80 {
            // El editor los recibe cuando el signo está entero.
            let sign = self.sign(byte)?;
            if let Some(editor) = &mut self.editing {
                for byte in sign {
                    editor.key(byte, files);
                }
                editor.draw(out);
            }
            return None;
        }
        if let Some(editor) = &mut self.editing {
            if byte == 0x1B {
                self.escape.push(byte);
            } else if editor.key(byte, files) {
                editor.draw(out);
            } else {
                self.editing = None;
                let _ = out.write_str(CLEAR);
                return self.resume(out, files);
            }
            return None;
        }
        match byte {
            0x1B => self.escape.push(byte),
            b'\r' | b'\n' => {
                let _ = out.write_str("\n");
                return self.run(out, files);
            }
            8 | 127 if self.at > 0 => {
                self.move_to(before(&self.line, self.at), out);
                self.delete(out);
            }
            key::DELETE => self.delete(out),
            key::LEFT if self.at > 0 => self.move_to(before(&self.line, self.at), out),
            key::RIGHT if self.at < self.line.len() => {
                self.move_to(after(&self.line, self.at), out)
            }
            key::HOME => self.move_to(0, out),
            key::END => self.move_to(self.line.len(), out),
            key::UP => self.browse(true, out),
            key::DOWN => self.browse(false, out),
            key::ERASE => self.replace(Vec::new(), out),
            key::REDRAW => {
                let _ = write!(out, "{CLEAR}{}", self.shown);
                show(out, &self.line);
                back(out, signs(&self.line[self.at..]));
            }
            key::INTERRUPT => {
                let _ = out.write_str("^C\n");
                self.prompt(out, files);
            }
            b'\t' => self.complete(out, files),
            b' '..=b'~' => self.insert(&[byte], out),
            0x80.. => {
                if let Some(sign) = self.sign(byte) {
                    self.insert(&sign, out);
                }
            }
            _ => {}
        }
        None
    }

    fn run(&mut self, out: &mut impl Write, files: &mut Files) -> Option<Command> {
        let line = self.line.trim_ascii().to_vec();
        if !line.is_empty() && self.history.last() != Some(&line) {
            if self.history.len() == HISTORY {
                self.history.remove(0);
            }
            self.history.push(line.clone());
        }
        self.ran = 0;
        match script::split(core::str::from_utf8(&line).unwrap_or_default()) {
            Ok(found) => self.queue = found.into(),
            Err(_) => {
                files.status = 2;
                let _ = writeln!(out, "{}", tr!("syntax error", "error de sintaxis"));
            }
        }
        self.advance(out, files)
    }

    /// Sigue con lo que falte de la línea o del script. La plataforma la llama
    /// tras ejecutar cada orden; sin nada pendiente, pide la siguiente.
    pub fn resume(&mut self, out: &mut impl Write, files: &mut Files) -> Option<Command> {
        // Detenida con Ctrl+C: no se sigue.
        if files.status == 130 {
            self.queue.clear();
        }
        self.advance(out, files)
    }

    fn advance(&mut self, out: &mut impl Write, files: &mut Files) -> Option<Command> {
        loop {
            if self.asking.is_some() || self.editing.is_some() || !self.pages.is_empty() {
                break;
            }
            let Some((join, text)) = self.queue.pop_front() else {
                break;
            };
            let skip = match join {
                Join::Then => false,
                Join::And => files.status != 0,
                Join::Or => files.status == 0,
            };
            if skip {
                continue;
            }
            self.ran += 1;
            if self.ran > MOST {
                self.queue.clear();
                let _ = writeln!(out, "{}", tr!("too many commands", "demasiadas órdenes"));
                break;
            }
            if let Some(command) = self.statement(&text, out, files) {
                return Some(command);
            }
        }
        self.prompt(out, files);
        None
    }

    /// Una orden ya separada. Devuelve la que deba ejecutar la plataforma.
    fn statement(
        &mut self,
        text: &str,
        out: &mut impl Write,
        files: &mut Files,
    ) -> Option<Command> {
        if let Some((name, value)) = script::assignment(text) {
            // El valor se expande, pero sin comillas alrededor.
            let value = script::expand(value, &self.variables, files);
            let value = value.trim_matches(['"', '\'']).into();
            self.variables.named.insert(name.into(), value);
            files.status = 0;
            return None;
        }
        let line = script::expand(text, &self.variables, files);
        if line.len() > LINE_BYTES {
            // Cortarla podría nombrar otro archivo.
            files.status = 1;
            let _ = writeln!(out, "{}", tr!("line too long", "línea demasiado larga"));
            return None;
        }
        files.status = 0;
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words[..] {
            [] => None,
            ["history"] => {
                for (number, line) in self.history.iter().enumerate() {
                    let _ = write!(out, "{:4}  ", number + 1);
                    show(out, line);
                    let _ = out.write_str("\n");
                }
                None
            }
            ["exit" | "logout"] if users::leave(files, &mut self.previous) => None,
            ["logout"] if users::created(files) => {
                self.queue.clear();
                self.asking = Some(Ask::Login);
                None
            }
            ["loadkeys", ..] => {
                load_keys_command(&words[1..], out, files);
                None
            }
            ["sh", ..] => {
                self.script(&words[1..], out, files);
                None
            }
            ["edit", ..] => {
                self.edit(words.get(1).copied(), words.get(2).copied(), out, files);
                None
            }
            // Solo la orden a secas: con tuberías o redirección no se puede
            // preguntar y la orden se niega sola.
            ["nano", "install", source] if crate::manager::warn(files, source, out) => {
                self.asking = Some(Ask::Install(source.into()));
                None
            }
            [
                order @ ("adduser" | "deluser" | "passwd" | "su" | "vault"),
                ..,
            ] => {
                let previous = &mut self.previous;
                self.asking = users::command(order, &words[1..], files, previous, out);
                None
            }
            _ => parse(line.as_bytes(), out),
        }
    }

    /// `sh <archivo> [argumentos]`: sus líneas van delante de lo pendiente.
    fn script(&mut self, words: &[&str], out: &mut impl Write, files: &mut Files) {
        let Some(&path) = words.first() else {
            files.status = 2;
            let _ = writeln!(out, "{}: sh <file> [args]", tr!("usage", "uso"));
            return;
        };
        let data = match files.whole(path) {
            Ok(data) => data,
            Err(problem) => {
                files.status = 1;
                let _ = writeln!(out, "sh: {path}: {}", problem.explain());
                return;
            }
        };
        let mut found = Vec::new();
        for (number, line) in String::from_utf8_lossy(&data).lines().enumerate() {
            match script::split(line.trim()) {
                Ok(statements) => found.extend(statements),
                // Con un error no se ejecuta nada.
                Err(_) => {
                    files.status = 2;
                    let error = tr!("syntax error in line", "error de sintaxis en la línea");
                    let _ = writeln!(out, "sh: {path}: {error} {}", number + 1);
                    return;
                }
            }
        }
        self.variables.arguments = words.iter().map(|&w| w.into()).collect();
        for statement in found.into_iter().rev() {
            self.queue.push_front(statement);
        }
    }
}
/// Donde se guarda la distribución del teclado.
const KEYBOARD: &str = "/0/etc/keyboard";

fn named(name: &str) -> Option<Layout> {
    match name {
        "es" => Some(Layout::Es),
        "us" => Some(Layout::Us),
        _ => None,
    }
}

fn load_keys(files: &mut Files) {
    if let Ok(data) = files.whole(KEYBOARD)
        && let Some(layout) = core::str::from_utf8(&data)
            .ok()
            .and_then(|n| named(n.trim()))
    {
        input::set_layout(layout);
    }
}

/// `loadkeys [es|us]`: cambia el teclado y lo recuerda.
fn load_keys_command(words: &[&str], out: &mut impl Write, files: &mut Files) {
    match words {
        [] => {
            let name = match input::layout() {
                Layout::Es => "es",
                Layout::Us => "us",
            };
            let _ = writeln!(out, "{name}");
        }
        [name] if named(name).is_some() => {
            input::set_layout(named(name).unwrap_or(Layout::Us));
            // Recién instalado aún no hay `/0/etc`.
            let _ = files.mkdir("/0/etc");
            let saved = files.save(KEYBOARD, alloc::format!("{name}\n").as_bytes());
            if let Err(problem) = saved {
                // Vale hasta apagar.
                let _ = writeln!(out, "loadkeys: {KEYBOARD}: {}", problem.explain());
            }
        }
        _ => {
            files.status = 2;
            let _ = writeln!(out, "{}: loadkeys [es|us]", tr!("usage", "uso"));
        }
    }
}

fn help(topic: &str, out: &mut impl Write) {
    if topic.is_empty() {
        let _ = write!(out, "{}:", tr!("commands", "órdenes"));
        for (name, _) in COMMANDS {
            let _ = write!(out, " {name}");
        }
        let _ = writeln!(out);
        return;
    }
    let _ = match COMMANDS.iter().find(|c| c.0 == topic) {
        Some((_, usage)) => writeln!(out, "{usage}"),
        None => writeln!(out, "help: {topic}: {}", tr!("unknown", "desconocida")),
    };
}

/// La orden de `line`; lo que no necesita a la plataforma se responde aquí.
pub fn parse(line: &[u8], out: &mut impl Write) -> Option<Command> {
    let line = line.trim_ascii();
    let kept = &line[..line.len().min(LINE_BYTES)];
    let mut words = line.split(|&b| b == b' ' || b == b'|' || b == b'>');
    let order = words.next().unwrap_or_default();
    // `nano run` lanza un programa; el resto de `nano` es de archivos.
    let manages = order == b"nano" && words.next() != Some(b"run");
    if manages || FILE.contains(&order) {
        return Some(Command::File(Line(kept.to_vec())));
    }
    if [&b"ip"[..], b"ping", b"nslookup", b"wget"].contains(&order) {
        return Some(Command::Network(Line(kept.to_vec())));
    }
    if [&b"kill"[..], b"systemctl"].contains(&order) {
        if crate::services::parse(line).is_some() {
            return Some(Command::Service(Line(kept.to_vec())));
        }
        let usage = COMMANDS.iter().find(|c| c.0.as_bytes() == order);
        let _ = writeln!(
            out,
            "{}: {}",
            tr!("usage", "uso"),
            usage.map_or("", |c| c.1)
        );
        return None;
    }
    match line {
        b"free" | b"memory" => Some(Command::Memory),
        b"ps" | b"services" => Some(Command::Services),
        b"reboot" => Some(Command::Reboot),
        b"poweroff" | b"shutdown" | b"halt" => Some(Command::Poweroff),
        b"exit" | b"logout" => Some(Command::Exit),
        b"setup-nano" => Some(Command::Setup),
        b"" => None,
        b"uname" | b"uname -a" => {
            let _ = writeln!(out, "Nano OS {}", env!("CARGO_PKG_VERSION"));
            None
        }
        b"clear" => {
            let _ = out.write_str(CLEAR);
            None
        }
        _ if order == b"help" => {
            let topic = line[order.len()..].trim_ascii();
            help(core::str::from_utf8(topic).unwrap_or_default(), out);
            None
        }
        _ if order == b"rmmod" => {
            let name = line[order.len()..].trim_ascii();
            if name.is_empty() {
                let _ = writeln!(out, "rmmod <module>");
                return None;
            }
            Some(Command::Remove(Line(name.to_vec())))
        }
        _ => Some(Command::Run(Line(kept.to_vec()))),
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
    use crate::fat32::tests::format;
    use alloc::boxed::Box;

    struct Console {
        shell: Shell,
        files: Files,
        out: String,
    }

    impl Console {
        fn new() -> Self {
            Console {
                shell: Shell::default(),
                files: Files::new(alloc::vec![Box::new(format(0))]),
                out: String::new(),
            }
        }

        fn typed(&mut self, text: &str) -> Option<Command> {
            text.bytes()
                .find_map(|byte| self.shell.feed(byte, &mut self.out, &mut self.files))
        }

        fn run(&mut self, text: &str) -> Vec<u8> {
            let command = self.typed(text);
            self.shell.prompt(&mut self.out, &mut self.files);
            match command {
                Some(Command::Run(line)) => line.0,
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn reads_lines_with_corrections() {
        let mut console = Console::new();
        assert_eq!(console.typed("memorz\x7fy\n"), Some(Command::Memory));
        console.shell.prompt(&mut console.out, &mut console.files);
        // Lo que no es una orden propia se busca como aplicación.
        assert_eq!(console.run("hello 3\n"), b"hello 3");
        assert!(console.out.ends_with("$ "));
        assert_eq!(console.typed(" exit \r"), Some(Command::Exit));
    }

    #[test]
    fn edits_and_remembers_lines() {
        let mut console = Console::new();
        // Izquierda, Inicio, Supr y Fin, por el puerto serie.
        assert_eq!(
            console.run("bd\x1b[Dc\x1b[Hxa\x1b[D\x1b[3~\x1b[F!\n"),
            b"xbcd!"
        );
        assert_eq!(console.run("two\n"), b"two");
        assert_eq!(console.run("\x1b[A\x1b[A\n"), b"xbcd!");
        assert_eq!(console.run("new\x1b[A\x1b[B\n"), b"new");
        assert_eq!(console.run("abc\x15def\n"), b"def");
        console.out.clear();
        assert_eq!(console.typed("oops\x03"), None);
        assert!(console.out.contains("^C\n") && console.out.ends_with("$ "));
    }

    #[test]
    fn keeps_users_and_passwords() {
        let mut console = Console::new();
        // Como la plataforma: ejecuta las órdenes de archivos y vuelve a preguntar.
        let step = |console: &mut Console, text: &str| {
            console.out.clear();
            let mut next = console.typed(text);
            while let Some(command) = next.take() {
                let Command::File(line) = command else {
                    panic!("{command:?}");
                };
                console.files.run(line.bytes(), &mut console.out);
                next = console.shell.resume(&mut console.out, &mut console.files);
            }
            console.out.clone()
        };
        assert!(step(&mut console, "whoami\n").contains("user\n"));
        assert!(step(&mut console, "adduser ana\n").ends_with("New password: "));
        assert!(step(&mut console, "secret\n").ends_with("Retype new password: "));
        // La contraseña no se ve.
        assert!(!step(&mut console, "secret\n").contains("secret"));
        assert!(step(&mut console, "adduser ana\n").contains("already exists"));
        assert!(step(&mut console, "adduser Bad\n").contains("bad name"));
        // Varias órdenes, variables, comodines y scripts.
        let line = "cd /0; X=hi && echo $X $USER > one.log && echo $?\n";
        let first = step(&mut console, line);
        let shown = step(&mut console, "cat *.log\n");
        assert!(shown.contains("hi "), "{first}|{shown}");
        let shown = step(&mut console, "cat none || echo no; cat none && echo yes\n");
        assert!(
            shown.contains("\nno\n") && !shown.contains("\nyes"),
            "{shown}"
        );
        step(&mut console, "echo 'echo arg=$1; sh run.sh $1' > run.sh\n");
        assert!(step(&mut console, "sh run.sh loop\n").contains("too many commands"));
        step(&mut console, "cd /\n");
        assert!(!step(&mut console, "loadkeys es\n").contains("loadkeys:"));
        assert!(step(&mut console, "cat /0/etc/keyboard\n").contains("es\n"));
        // Tras detener algo con Ctrl+C la consola sigue atendiendo.
        console.files.status = 130;
        assert!(step(&mut console, "echo status=$?\n").contains("status=130\n"));
        // La ñ y los acentos son un solo signo: se borran y se recorren así.
        step(
            &mut console,
            "echo añ\x08ño canción\x1b[D\x08o\x05 > /0/tildes\n",
        );
        assert!(
            step(&mut console, "cat /0/til*\n").contains("año cancion"),
            "{}",
            console.out
        );
        // El almacén: crear, releer y fallar la contraseña.
        crate::entropy::add(b"pruebas");
        assert!(step(&mut console, "vault set wifi\n").ends_with("Vault password: "));
        assert!(step(&mut console, "correct horse\n").ends_with("Retype vault password: "));
        assert!(step(&mut console, "correct horse\n").ends_with("Secret: "));
        assert!(!step(&mut console, "hunter2\n").contains("hunter2"));
        assert!(step(&mut console, "vault get wifi\n").ends_with("Vault password: "));
        assert!(step(&mut console, "correct horse\n").contains("hunter2"));
        step(&mut console, "vault get wifi\n");
        assert!(step(&mut console, "wrong horse\n").contains("wrong password"));
        assert!(step(&mut console, "logout\n").ends_with("login: "));
        assert!(step(&mut console, "ana\n").ends_with("Password: "));
        assert!(step(&mut console, "wrong\n").contains("Login incorrect"));
        step(&mut console, "ana\n");
        assert!(step(&mut console, "secret\n").contains("ana\x1b[0m\x1b[1m@nanoos"));
        assert!(step(&mut console, "pwd\n").contains("/0/home/ana\n"));
        assert!(step(&mut console, "adduser bob\n").contains("administrator"));
        // `user` no tiene contraseña: `su` entra y `exit` vuelve.
        assert!(step(&mut console, "su user\n").contains("user\x1b[0m\x1b[1m@nanoos"));
        assert!(step(&mut console, "deluser ana\n").contains("logged in"));
        assert!(step(&mut console, "exit\n").contains("ana\x1b[0m\x1b[1m@nanoos"));
        assert!(step(&mut console, "id\n").contains("user=ana role=normal"));
        // Al arrancar de nuevo, hay que identificarse.
        console.shell = Shell::default();
        console.out.clear();
        console.shell.prompt(&mut console.out, &mut console.files);
        assert_eq!(console.out, "login: ");
        // Cinco fallos seguidos y hay que esperar, aunque sea la buena.
        for _ in 0..5 {
            step(&mut console, "ana\n");
            assert!(step(&mut console, "wrong\n").contains("Login incorrect"));
        }
        step(&mut console, "ana\n");
        let held = step(&mut console, "secret\n");
        assert!(held.contains("too many attempts") && held.ends_with("login: "));
    }

    #[test]
    fn completes_commands_and_paths() {
        let mut console = Console::new();
        assert!(console.typed("mkd\t/0/folder\n").is_some());
        console.files.run(b"mkdir /0/folder", &mut String::new());
        console.shell.prompt(&mut console.out, &mut console.files);
        assert_eq!(console.run("x /0/fo\t.\n"), b"x /0/folder/.");
    }

    #[test]
    fn long_lines_are_cut() {
        let mut console = Console::new();
        for _ in 0..LINE_BYTES + 20 {
            assert_eq!(console.typed("a"), None);
        }
        assert_eq!(console.out.len(), LINE_BYTES);
    }
}
