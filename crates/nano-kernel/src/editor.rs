//! Editor de texto de la consola, `edit <archivo>`, con las teclas de siempre:
//! Ctrl+O guarda, Ctrl+X sale, Ctrl+K corta la línea y Ctrl+U la pega.
//!
//! Dibuja en 80×24 con secuencias ANSI, así vale igual por el puerto serie y en
//! pantalla, y solo repinta las filas que cambian. Solo se escribe ASCII; lo
//! demás que haya en el archivo se ve como `?` y se guarda intacto.

use crate::files::Files;
use crate::input::key;
use crate::shell::{after, before, continues, signs};
use alloc::{format, string::String, vec, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;

const ROWS: usize = 24;
/// Una menos que las 80 del terminal: escribir en la última salta de línea.
const COLUMNS: usize = 79;
/// Filas de texto: quitando el título y la ayuda.
const TEXT: usize = ROWS - 2;
/// El archivo entero está en memoria, y el heap del kernel es pequeño.
pub const LARGEST: u64 = 512 * 1024;
const SAVE: u8 = 15;
const CUT: u8 = 11;
const PASTE: u8 = key::ERASE;
const QUIT: u8 = 24;

pub struct Editor {
    path: String,
    /// Siempre hay al menos una.
    lines: Vec<Vec<u8>>,
    row: usize,
    column: usize,
    /// Primera fila y columna que se ven.
    top: usize,
    left: usize,
    modified: bool,
    /// Se ha pedido salir con cambios sin guardar.
    leaving: bool,
    cut: Vec<Vec<u8>>,
    /// Si lo último fue cortar: los cortes seguidos se juntan.
    cutting: bool,
    message: String,
    /// Lo que hay pintado en cada fila.
    drawn: Vec<String>,
}

impl Editor {
    /// Abre `path`, que puede no existir todavía. `Err` con lo que se explica.
    pub fn open(files: &mut Files, path: &str) -> Result<Editor, String> {
        let data = match files.stat(path) {
            Ok((true, _)) => return Err(tr!("is a directory", "es un directorio").into()),
            Ok((false, size)) if size > LARGEST => {
                return Err(tr!("file too large", "archivo demasiado grande").into());
            }
            Ok(_) => files.whole(path).map_err(|e| String::from(e.explain()))?,
            Err(_) => Vec::new(),
        };
        let text = data.strip_suffix(b"\n").unwrap_or(&data);
        Ok(Editor {
            path: path.into(),
            lines: text.split(|&b| b == b'\n').map(<[u8]>::to_vec).collect(),
            row: 0,
            column: 0,
            top: 0,
            left: 0,
            modified: false,
            leaving: false,
            cut: Vec::new(),
            cutting: false,
            message: String::new(),
            drawn: vec![String::new(); ROWS],
        })
    }

    fn save(&mut self, files: &mut Files) {
        let mut data = self.lines.join(&b'\n');
        if self.lines != [Vec::new()] {
            data.push(b'\n');
        }
        self.message = match files.save(&self.path, &data) {
            Ok(()) => {
                self.modified = false;
                format!(
                    "{}: {}",
                    tr!("saved, lines", "guardado, líneas"),
                    self.lines.len()
                )
            }
            Err(problem) => problem.explain().into(),
        };
    }

    /// Un byte tecleado (las flechas, como sus controles). `false` al salir.
    pub fn key(&mut self, byte: u8, files: &mut Files) -> bool {
        self.message.clear();
        if self.leaving {
            let yes = tr!("y", "s").as_bytes()[0];
            if byte.eq_ignore_ascii_case(&yes) {
                self.save(files);
                // Si no se pudo guardar, no se pierde lo escrito.
                return self.modified;
            }
            if byte.eq_ignore_ascii_case(&b'n') {
                return false;
            }
            self.leaving = false;
            return true;
        }
        let cutting = core::mem::replace(&mut self.cutting, byte == CUT);
        let length = self.lines[self.row].len();
        let line = &self.lines[self.row];
        let (back, next) = (before(line, self.column), after(line, self.column));
        match byte {
            QUIT if self.modified => self.leaving = true,
            QUIT => return false,
            SAVE => self.save(files),
            CUT => {
                if !cutting {
                    self.cut.clear();
                }
                self.cut.push(self.lines.remove(self.row));
                if self.lines.is_empty() {
                    self.lines.push(Vec::new());
                }
                self.row = self.row.min(self.lines.len() - 1);
                self.column = 0;
                self.modified = true;
            }
            PASTE if !self.cut.is_empty() => {
                for line in &self.cut {
                    self.lines.insert(self.row, line.clone());
                    self.row += 1;
                }
                self.column = 0;
                self.modified = true;
            }
            b'\r' | b'\n' => {
                let rest = self.lines[self.row].split_off(self.column);
                self.row += 1;
                self.column = 0;
                self.lines.insert(self.row, rest);
                self.modified = true;
            }
            8 | 127 if self.column > 0 => {
                self.lines[self.row].drain(back..self.column);
                self.column = back;
                self.modified = true;
            }
            8 | 127 if self.row > 0 => {
                let line = self.lines.remove(self.row);
                self.row -= 1;
                self.column = self.lines[self.row].len();
                self.lines[self.row].extend(line);
                self.modified = true;
            }
            key::DELETE if self.column < length => {
                self.lines[self.row].drain(self.column..next);
                self.modified = true;
            }
            key::DELETE if self.row + 1 < self.lines.len() => {
                let line = self.lines.remove(self.row + 1);
                self.lines[self.row].extend(line);
                self.modified = true;
            }
            key::LEFT if self.column > 0 => self.column = back,
            key::RIGHT if self.column < length => self.column = next,
            key::UP => self.row = self.row.saturating_sub(1),
            key::DOWN => self.row = (self.row + 1).min(self.lines.len() - 1),
            key::HOME => self.column = 0,
            key::END => self.column = length,
            b'\t' | b' '..=b'~' | 0x80.. if self.size() < LARGEST as usize => {
                let spaces = if byte == b'\t' {
                    4 - self.column % 4
                } else {
                    1
                };
                let byte = if byte == b'\t' { b' ' } else { byte };
                for _ in 0..spaces {
                    self.lines[self.row].insert(self.column, byte);
                    self.column += 1;
                }
                self.modified = true;
            }
            _ => {}
        }
        let line = &self.lines[self.row];
        self.column = self.column.min(line.len());
        // Subiendo o bajando no se queda a mitad de un signo.
        while line.get(self.column).is_some_and(|&b| continues(b)) {
            self.column -= 1;
        }
        true
    }

    fn size(&self) -> usize {
        self.lines.iter().map(|line| line.len() + 1).sum()
    }

    /// La fila de texto `at` de la pantalla, con el cursor en vídeo inverso.
    fn text(&self, at: usize) -> String {
        let mut shown = String::new();
        let number = self.top + at;
        let Some(line) = self.lines.get(number) else {
            return shown;
        };
        let cursor = (number == self.row).then(|| signs(&line[..self.column]));
        // Lo que no sea UTF-8 se ve como `?`.
        let mut characters = line
            .utf8_chunks()
            .flat_map(|chunk| {
                let broken = chunk.invalid().first().map(|_| '?');
                chunk.valid().chars().chain(broken)
            })
            .skip(self.left);
        for column in self.left..self.left + COLUMNS {
            let character = match characters.next() {
                Some('\t' | '\r') => ' ',
                Some(c) if c.is_control() => '?',
                Some(c) => c,
                None if cursor == Some(column) => ' ',
                None => break,
            };
            if cursor == Some(column) {
                let _ = write!(shown, "\x1b[7m{character}\x1b[0m");
            } else {
                shown.push(character);
            }
        }
        shown
    }
    /// Pinta lo que haya cambiado.
    pub fn draw(&mut self, out: &mut impl Write) {
        // Que el cursor se vea.
        self.top = self
            .top
            .min(self.row)
            .max((self.row + 1).saturating_sub(TEXT));
        // En signos, no en bytes.
        let column = signs(&self.lines[self.row][..self.column]);
        self.left = self
            .left
            .min(column)
            .max((column + 1).saturating_sub(COLUMNS));
        let mut title = format!("  edit  {}", self.path);
        if self.modified {
            title.push_str(tr!("  (modified)", "  (modificado)"));
        }
        let status = match (self.leaving, self.message.is_empty()) {
            (true, _) => tr!("Save changes? [y/n]", "¿Guardar los cambios? [s/n]").into(),
            (false, false) => self.message.clone(),
            (false, true) => tr!(
                "^O Save   ^X Exit   ^K Cut line   ^U Paste",
                "^O Guardar   ^X Salir   ^K Cortar línea   ^U Pegar"
            )
            .into(),
        };
        let fresh = self.drawn.iter().all(String::is_empty);
        if fresh {
            let _ = out.write_str("\x1b[2J");
        }
        for at in 0..ROWS {
            let mut row = match at {
                0 => title.chars().take(COLUMNS).collect(),
                _ if at == ROWS - 1 => status.chars().take(COLUMNS).collect(),
                _ => self.text(at - 1),
            };
            // Una fila vacía se distingue de una sin pintar.
            row.push_str("\x1b[K");
            if row != self.drawn[at] {
                let _ = write!(out, "\x1b[{};1H{row}", at + 1);
                self.drawn[at] = row;
            }
        }
        let (row, column) = (self.row - self.top + 2, self.column - self.left + 1);
        let _ = write!(out, "\x1b[{row};{column}H");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Files {
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        Files::new(vec![alloc::boxed::Box::new(disk)])
    }

    fn press(editor: &mut Editor, files: &mut Files, keys: &[u8]) -> bool {
        keys.iter().all(|&byte| editor.key(byte, files))
    }

    #[test]
    fn writes_cuts_pastes_and_saves() {
        let mut files = files();
        let mut editor = Editor::open(&mut files, "/0/note").unwrap();
        assert!(press(&mut editor, &mut files, b"one\ntwo\nthree"));
        // Arriba dos veces, cortar dos líneas y pegarlas al final.
        let keys = [key::UP, key::UP, CUT, CUT, key::END, b'\n', PASTE, SAVE];
        assert!(press(&mut editor, &mut files, &keys));
        assert_eq!(files.whole("/0/note").unwrap(), b"three\none\ntwo\n\n");
        assert!(!editor.key(QUIT, &mut files));
    }

    #[test]
    fn leaving_with_changes_asks_first() {
        let mut files = files();
        files.save("/0/note", b"a\tb\xff\n").unwrap();
        let mut editor = Editor::open(&mut files, "/0/note").unwrap();
        assert!(press(&mut editor, &mut files, &[b'x', QUIT]));
        assert!(!editor.key(b'n', &mut files));
        assert_eq!(files.whole("/0/note").unwrap(), b"a\tb\xff\n");
        let mut editor = Editor::open(&mut files, "/0/note").unwrap();
        assert!(press(&mut editor, &mut files, &[b'x', QUIT]));
        assert!(!editor.key(tr!("y", "s").as_bytes()[0], &mut files));
        assert_eq!(files.whole("/0/note").unwrap(), b"xa\tb\xff\n");
    }

    #[test]
    fn only_changed_rows_are_painted_and_the_cursor_stays_visible() {
        let mut files = files();
        let mut editor = Editor::open(&mut files, "/0/note").unwrap();
        let mut out = String::new();
        editor.draw(&mut out);
        assert!(out.contains("edit  /0/note") && out.contains("^X"));
        assert!(press(&mut editor, &mut files, &[b'\n'; 40]));
        assert!(press(&mut editor, &mut files, &[b'z'; 100]));
        out.clear();
        editor.draw(&mut out);
        assert!(editor.top == 19 && editor.left == 22);
        out.clear();
        editor.key(b'q', &mut files);
        editor.draw(&mut out);
        assert!(out.matches(";1H").count() == 1, "{out}");
    }
}
