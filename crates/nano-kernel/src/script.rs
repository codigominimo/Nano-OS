//! Lo que hace de la consola un shell: varias órdenes en una línea (`;`, `&&`,
//! `||`), variables, comodines y comentarios. No hay `if` ni `for`.

use crate::files::Files;
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};

/// Con qué se une una orden a la anterior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    /// `;` o el principio: se ejecuta siempre.
    #[default]
    Then,
    /// `&&`: solo si la anterior fue bien.
    And,
    /// `||`: solo si falló.
    Or,
}

/// Falta una orden a un lado de `&&` o `||`.
#[derive(Debug)]
pub struct Incomplete;

/// Parte `line` en órdenes, sin mirar dentro de las comillas.
pub fn split(line: &str) -> Result<Vec<(Join, String)>, Incomplete> {
    let mut found = Vec::new();
    let mut join = Join::Then;
    let mut current = String::new();
    let mut quote = None;
    let mut characters = line.chars().peekable();
    while let Some(c) = characters.next() {
        let next = match (quote, c) {
            (Some(q), c) => {
                quote = (c != q).then_some(q);
                None
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                None
            }
            (None, '#') if current.is_empty() || current.ends_with(' ') => break,
            (None, ';') => Some(Join::Then),
            (None, '&') if characters.next_if_eq(&'&').is_some() => Some(Join::And),
            (None, '|') if characters.next_if_eq(&'|').is_some() => Some(Join::Or),
            _ => None,
        };
        let Some(next) = next else {
            current.push(c);
            continue;
        };
        let text = core::mem::take(&mut current);
        if !text.trim().is_empty() {
            found.push((join, text.trim().into()));
        } else if next != Join::Then || join != Join::Then {
            return Err(Incomplete);
        }
        join = next;
    }
    if !current.trim().is_empty() {
        found.push((join, current.trim().into()));
    } else if join != Join::Then {
        return Err(Incomplete);
    }
    Ok(found)
}

/// Lo que puede sustituirse en una orden.
#[derive(Default)]
pub struct Variables {
    pub named: BTreeMap<String, String>,
    /// `$0`, `$1`… del script en marcha.
    pub arguments: Vec<String>,
}

impl Variables {
    fn get(&self, name: &str, files: &mut Files) -> String {
        match name {
            "?" => return format!("{}", files.status),
            "#" => return format!("{}", self.arguments.len().saturating_sub(1)),
            _ => {}
        }
        if let Ok(number) = name.parse::<usize>() {
            return self.arguments.get(number).cloned().unwrap_or_default();
        }
        if let Some(value) = self.named.get(name) {
            return value.clone();
        }
        match name {
            "USER" => files.user.clone(),
            "HOME" => crate::users::home_of(files).unwrap_or_else(|| "/".into()),
            "PWD" => match files.full(".") {
                current if current.is_empty() => "/".into(),
                current => current,
            },
            _ => String::new(),
        }
    }
}

/// `NOMBRE=valor`: el nombre y el resto.
pub fn assignment(text: &str) -> Option<(&str, &str)> {
    let (name, value) = text.split_once('=')?;
    let letter = |c: char| c.is_ascii_alphabetic() || c == '_';
    let valid = name.starts_with(letter) && name.chars().all(|c| letter(c) || c.is_ascii_digit());
    valid.then_some((name, value))
}

#[derive(Default)]
struct Word {
    text: String,
    /// Los mismos signos, marcando cuáles son comodines.
    pattern: Vec<(char, bool)>,
    started: bool,
}

impl Word {
    fn push(&mut self, c: char, plain: bool) {
        self.started = true;
        self.text.push(c);
        self.pattern.push((c, plain && matches!(c, '*' | '?')));
    }

    /// La palabra, o los archivos que encajan en ella.
    fn finish(&mut self, files: &mut Files, out: &mut Vec<String>) {
        let word = core::mem::take(self);
        if !word.started {
            return;
        }
        let found = match word.pattern.iter().any(|c| c.1) {
            true => glob(files, &word.pattern),
            false => Vec::new(),
        };
        // Sin nada que encaje, se queda como está, igual que en Linux.
        match found.is_empty() {
            true => out.push(quoted(&word.text)),
            false => out.extend(found.iter().map(|path| quoted(path))),
        }
    }
}

/// `word` entre comillas si hace falta para que siga siendo una sola palabra.
fn quoted(word: &str) -> String {
    let special = |c: char| matches!(c, ' ' | '|' | '>' | '"' | '\'');
    if !word.is_empty() && !word.contains(special) {
        return word.into();
    }
    if !word.contains('"') {
        return format!("\"{word}\"");
    }
    // Cada comilla doble, entre simples.
    let parts: Vec<String> = word.split('"').map(|p| format!("\"{p}\"")).collect();
    parts.join("'\"'")
}

fn fits(pattern: &[(char, bool)], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((('*', true), rest)) => (0..=name.len()).any(|at| fits(rest, &name[at..])),
        Some((&(c, wild), rest)) => name
            .split_first()
            .is_some_and(|(&n, name)| (wild && c == '?' || c == n) && fits(rest, name)),
    }
}

/// Las rutas que encajan, en orden; los ocultos solo si se pide el punto.
fn glob(files: &mut Files, pattern: &[(char, bool)]) -> Vec<String> {
    let absolute = pattern.first().is_some_and(|c| c.0 == '/');
    let mut found = alloc::vec![String::from(if absolute { "/" } else { "" })];
    let parts = pattern.split(|c| c.0 == '/').filter(|p| !p.is_empty());
    for part in parts {
        let mut next = Vec::new();
        for base in &found {
            let join = |name: &str| match base.as_str() {
                "" => String::from(name),
                "/" => format!("/{name}"),
                _ => format!("{base}/{name}"),
            };
            if !part.iter().any(|c| c.1) {
                let name: String = part.iter().map(|c| c.0).collect();
                let path = join(&name);
                if files.stat(&path).is_ok() {
                    next.push(path);
                }
                continue;
            }
            let folder = if base.is_empty() { "." } else { base };
            let mut names = files.names(folder).unwrap_or_default();
            names.sort();
            let dotted = part.first().is_some_and(|c| c.0 == '.');
            for name in &names {
                let name = name.trim_end_matches('/');
                let characters: Vec<char> = name.chars().collect();
                if (dotted || !name.starts_with('.')) && fits(part, &characters) {
                    next.push(join(name));
                }
            }
        }
        found = next;
    }
    found
}

/// Sustituye variables y comodines. Lo que devuelve conserva `|`, `>` y `>>`, y
/// lleva comillas donde hagan falta.
pub fn expand(text: &str, variables: &Variables, files: &mut Files) -> String {
    let mut words = Vec::new();
    let mut word = Word::default();
    let mut quote = None;
    let mut characters = text.chars().peekable();
    while let Some(c) = characters.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.started = true;
            }
            (None | Some('"'), '$') => {
                let mut name = String::new();
                if characters.next_if_eq(&'{').is_some() {
                    while let Some(c) = characters.next().filter(|&c| c != '}') {
                        name.push(c);
                    }
                } else if let Some(c) = characters.next_if(|c| matches!(c, '?' | '#' | '0'..='9')) {
                    name.push(c);
                } else {
                    let part = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
                    while let Some(c) = characters.next_if(part) {
                        name.push(c);
                    }
                }
                if name.is_empty() {
                    word.push('$', false);
                    continue;
                }
                // Sin comillas, los espacios del valor separan palabras.
                for c in variables.get(&name, files).chars() {
                    match quote.is_none() && c.is_whitespace() {
                        true => word.finish(files, &mut words),
                        false => word.push(c, false),
                    }
                }
                word.started |= quote.is_some();
            }
            (None, ' ') => word.finish(files, &mut words),
            (None, '|' | '>') => {
                word.finish(files, &mut words);
                let double = c == '>' && characters.next_if_eq(&'>').is_some();
                words.push(match double {
                    true => ">>".into(),
                    false => c.into(),
                });
            }
            (None, c) => word.push(c, true),
            (Some(_), c) => word.push(c, false),
        }
    }
    word.finish(files, &mut words);
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn files() -> Files {
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        Files::new(vec![alloc::boxed::Box::new(disk)])
    }

    #[test]
    fn splits_outside_quotes() {
        let found = split("a; b && c || d 'x;y' # z; w").unwrap();
        let shown: Vec<(Join, &str)> = found.iter().map(|p| (p.0, p.1.as_str())).collect();
        let wanted = [
            (Join::Then, "a"),
            (Join::Then, "b"),
            (Join::And, "c"),
            (Join::Or, "d 'x;y'"),
        ];
        assert_eq!(shown, wanted);
        assert_eq!(split("echo a#b | wc").unwrap()[0].1, "echo a#b | wc");
        for bad in ["&& a", "a &&", "a || ; b"] {
            assert!(split(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn variables_and_wildcards() {
        let mut files = files();
        for name in ["/0/b.txt", "/0/a.txt", "/0/.h.txt", "/0/my file.txt"] {
            files.save(name, b"").unwrap();
        }
        files.change("/0").unwrap();
        let mut variables = Variables::default();
        variables.named.insert("X".into(), "one two".into());
        variables.arguments = vec!["s".into(), "first".into()];
        let mut run = |text: &str| expand(text, &variables, &mut files);
        assert_eq!(run("echo *.txt"), "echo a.txt b.txt \"my file.txt\"");
        assert_eq!(run("echo '*.txt' \"$X\"|wc"), "echo *.txt \"one two\" | wc");
        assert_eq!(
            run("echo $X ${X}x '$X' $1 $# $"),
            "echo one two one twox $X first 1 $"
        );
        assert_eq!(
            run("ls /0/?.txt *.none>>f"),
            "ls /0/a.txt /0/b.txt *.none >> f"
        );
        assert_eq!(run("echo $NONE end \"\""), "echo end \"\"");
        assert_eq!(assignment("A_1=x y"), Some(("A_1", "x y")));
        assert!(assignment("1=x").is_none() && assignment("ls -a").is_none());
    }
}
