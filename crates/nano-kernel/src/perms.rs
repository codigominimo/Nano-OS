//! Los permisos de los archivos, como en Linux: dueño y modo (`rwx` para él y
//! para los demás; no hay grupos).
//!
//! No los guarda el sistema de archivos, así que valen igual en todos: lo que
//! está en `/N/home/<nombre>` es de ese usuario y su carpeta es privada
//! (700); el resto es de `root`, con 755 las carpetas y 644 los archivos. Solo
//! lo que difiere se anota en `/N/etc/permissions`. Un administrador puede con
//! todo.

use crate::files::{Failure, Files};
use alloc::{format, string::String, vec::Vec};

pub const ROOT: &str = "root";
pub const READ: u16 = 4;
pub const WRITE: u16 = 2;
pub const ENTER: u16 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rights {
    pub owner: String,
    pub mode: u16,
}

impl Rights {
    fn allow(&self, user: &str, want: u16) -> bool {
        let shift = if self.owner == user { 6 } else { 0 };
        (self.mode >> shift) & want == want
    }

    /// `drwxr-xr-x`.
    pub fn text(&self, directory: bool) -> String {
        let mut text = String::from(if directory { "d" } else { "-" });
        for shift in [6, 3, 0] {
            for (bit, letter) in [(READ, 'r'), (WRITE, 'w'), (ENTER, 'x')] {
                let set = (self.mode >> shift) & bit != 0;
                text.push(if set { letter } else { '-' });
            }
        }
        text
    }
}

/// La ruta con la que se anota: FAT no distingue mayúsculas ni los puntos y
/// espacios del final.
fn key(full: &str) -> String {
    full.split('/')
        .map(|part| part.trim_end_matches(['.', ' ']).to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

fn usual(key: &str, directory: bool) -> Rights {
    let mut parts = key.split('/').skip(2);
    let (first, second, rest) = (parts.next(), parts.next(), parts.next());
    let owner = match (first, second) {
        (Some("home"), Some(name)) => name,
        _ => ROOT,
    };
    let secret = matches!(
        (first, second, rest),
        (Some("etc"), Some("passwd" | "permissions"), None)
    );
    let mode = match (first, second, rest) {
        (Some("nano"), Some("security.log"), None) => 0o600,
        // Cifrados, y aun así solo los abre su dueño a través de `vault`.
        (Some("nano"), Some(name), None) if name.ends_with(".vault") => 0o600,
        _ if secret => 0o600,
        (Some("home"), Some(_), None) => 0o700,
        _ if directory => 0o755,
        _ => 0o644,
    };
    Rights {
        owner: owner.into(),
        mode,
    }
}

fn store(files: &mut Files) -> Option<String> {
    let volume = (0..files.volume_count()).find(|&n| files.holds_system(n))?;
    Some(format!("/{volume}/etc/permissions"))
}

fn load(files: &mut Files) -> Vec<(String, Rights)> {
    let Some(path) = store(files) else {
        return Vec::new();
    };
    let data = files
        .as_root(|files| files.whole(&path))
        .unwrap_or_default();
    let text = String::from_utf8(data).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            let mode = u16::from_str_radix(parts.next()?, 8).ok()?;
            let owner = parts.next()?.into();
            Some((parts.next()?.into(), Rights { owner, mode }))
        })
        .collect()
}

fn save(files: &mut Files, records: &[(String, Rights)]) -> Result<(), Failure> {
    let path = store(files).ok_or(Failure::Denied)?;
    let text: String = records
        .iter()
        .map(|(at, r)| format!("{:o} {} {at}\n", r.mode, r.owner))
        .collect();
    files.as_root(|files| {
        let folder = path.rsplit_once('/').map_or("", |p| p.0);
        if files.stat(folder).is_err() {
            files.mkdir(folder)?;
        }
        files.save(&path, text.as_bytes())
    })
}

fn of(records: &[(String, Rights)], key: &str, directory: bool) -> Rights {
    let found = records.iter().find(|r| r.0 == key);
    found.map_or_else(|| usual(key, directory), |r| r.1.clone())
}

/// Dueño y modo de `full`, una ruta absoluta.
pub(crate) fn rights(files: &mut Files, full: &str, directory: bool) -> Rights {
    of(&load(files), &key(full), directory)
}

/// Si el usuario puede `want` en `full` y entrar en las carpetas que lo
/// contienen.
pub(crate) fn check(
    files: &mut Files,
    path: &str,
    directory: bool,
    want: u16,
) -> Result<(), Failure> {
    let result = decide(files, path, directory, want);
    if matches!(result, Err(Failure::Denied)) {
        crate::audit::record(crate::audit::Kind::FileDenied);
    }
    result
}

fn decide(files: &mut Files, full: &str, directory: bool, want: u16) -> Result<(), Failure> {
    if files.admin {
        return Ok(());
    }
    // Los nombres cortos de FAT (`PERMIS~1`) burlarían lo anotado.
    if full.contains('~') {
        return Err(Failure::Denied);
    }
    let records = load(files);
    let key = key(full);
    for (at, _) in key.match_indices('/').skip(1) {
        if !of(&records, &key[..at], true).allow(&files.user, ENTER) {
            return Err(Failure::Denied);
        }
    }
    match want == 0 || of(&records, &key, directory).allow(&files.user, want) {
        true => Ok(()),
        false => Err(Failure::Denied),
    }
}

/// `chmod` y `chown`: anota lo nuevo, o lo borra si es lo de siempre.
pub(crate) fn set(
    files: &mut Files,
    full: &str,
    directory: bool,
    new: Rights,
) -> Result<(), Failure> {
    let mut records = load(files);
    let key = key(full);
    records.retain(|r| r.0 != key);
    if new != usual(&key, directory) {
        records.push((key, new));
    }
    save(files, &records)
}

/// Lo recién creado es de quien lo crea.
pub(crate) fn created(files: &mut Files, full: &str, directory: bool) {
    let mut new = usual(&key(full), directory);
    if !files.admin && new.owner != files.user {
        new.owner = files.user.clone();
        let _ = set(files, full, directory, new);
    }
}

/// Lo anotado de `full` y de lo que contiene pasa a `to`, o se olvida.
pub(crate) fn moved(files: &mut Files, full: &str, to: Option<&str>) {
    let mut records = load(files);
    let old = key(full);
    let inside = format!("{old}/");
    let ours = |at: &str| at == old || at.starts_with(&inside);
    if !records.iter().any(|r| ours(&r.0)) {
        return;
    }
    match to.map(key) {
        Some(new) => records
            .iter_mut()
            .filter(|r| ours(&r.0))
            .for_each(|r| r.0 = format!("{new}{}", &r.0[old.len()..])),
        None => records.retain(|r| !ours(&r.0)),
    }
    let _ = save(files, &records);
}

/// El modo que resulta de aplicar `755` o `u+x,o-r` a `mode`.
pub(crate) fn parse_mode(text: &str, mode: u16) -> Option<u16> {
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return u16::from_str_radix(text, 8).ok().filter(|&m| m <= 0o777);
    }
    text.split(',').try_fold(mode, |mode, clause| {
        let at = clause.find(['+', '-', '='])?;
        let (who, rest) = clause.split_at(at);
        let mut chosen = 0;
        for letter in who.chars() {
            chosen |= match letter {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                'a' => 0o777,
                _ => return None,
            };
        }
        if who.is_empty() {
            chosen = 0o777;
        }
        let mut bits = 0;
        for letter in rest[1..].chars() {
            bits |= match letter {
                'r' => 0o444,
                'w' => 0o222,
                'x' => 0o111,
                _ => return None,
            };
        }
        Some(match &rest[..1] {
            "+" => mode | (bits & chosen),
            "-" => mode & !(bits & chosen),
            _ => mode & !chosen | (bits & chosen),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_modes() {
        assert_eq!(usual("/0/home/ana", true).mode, 0o700);
        assert_eq!(usual("/0/home/ana/note", false).owner, "ana");
        assert_eq!(usual("/0/etc/passwd", false).mode, 0o600);
        assert_eq!(usual("/0/x", false).text(false), "-rw-r--r--");
        assert_eq!(key("/0/ETC./Passwd "), "/0/etc/passwd");
        assert_eq!(parse_mode("600", 0o644), Some(0o600));
        assert_eq!(parse_mode("u+x,o-r", 0o644), Some(0o740));
        assert_eq!(parse_mode("a=r", 0o755), Some(0o444));
        assert_eq!(parse_mode("+w", 0o444), Some(0o666));
        assert_eq!(parse_mode("999", 0), None);
        assert_eq!(parse_mode("u+z", 0), None);
    }
}
