//! Las órdenes de archivos de la consola, como en Linux. La raíz `/` contiene
//! los volúmenes FAT32 de todos los discos, numerados: `/0`, `/1`…

use crate::fat32::{self, Error, Volume};
use crate::install::Disk;
use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;

/// Lo más que enseña `cat`.
const CAT_BYTES: usize = 4096;
/// Lo más que se copia o amplía: el montón del kernel es pequeño.
const COPY_BYTES: usize = 64 * 1024;

pub struct Files {
    disks: Vec<Box<dyn Disk>>,
    /// Carpeta actual, sin la barra final; vacía es la raíz.
    current: String,
}

enum Failure {
    Fat(Error),
    ReadOnlyRoot,
    TooBig,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Failure::Fat(error)
    }
}

/// `path` desde `current`, sin `.`, `..` ni barras de más.
fn resolve(current: &str, path: &str) -> String {
    let base = if path.starts_with('/') { "" } else { current };
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.iter().flat_map(|part| ["/", part]).collect()
}

fn explain(failure: Failure) -> &'static str {
    match failure {
        Failure::ReadOnlyRoot => tr!(
            "read-only: use a volume, such as /0",
            "solo lectura: usa un volumen, como /0"
        ),
        Failure::TooBig => tr!("file too large", "archivo demasiado grande"),
        Failure::Fat(error) => match error {
            Error::Disk => tr!("input/output error", "error de entrada o salida"),
            Error::Corrupt => tr!("damaged volume", "volumen dañado"),
            Error::NotFound => tr!("no such file or directory", "no existe"),
            Error::BadName => tr!("name must be 8.3", "el nombre ha de ser 8.3"),
            Error::Full => tr!("no space left", "no queda espacio"),
            Error::IsDirectory => tr!("is a directory", "es un directorio"),
        },
    }
}

fn name(short: &[u8; 11]) -> String {
    let lower = |bytes: &[u8]| -> String {
        let bytes = bytes.trim_ascii_end().iter();
        bytes.map(|&b| char::from(b.to_ascii_lowercase())).collect()
    };
    let (base, extension) = (lower(&short[..8]), lower(&short[8..]));
    match extension.is_empty() {
        true => base,
        false => [&base, ".", &extension].concat(),
    }
}

impl Files {
    pub fn new(disks: Vec<Box<dyn Disk>>) -> Self {
        Files {
            disks,
            current: String::new(),
        }
    }

    fn volumes(&mut self) -> Vec<(usize, Volume)> {
        let mut found = Vec::new();
        for (index, disk) in self.disks.iter_mut().enumerate() {
            let volumes = fat32::volumes(disk.as_mut()).into_iter();
            found.extend(volumes.map(|volume| (index, volume)));
        }
        found
    }

    /// El disco, el volumen y la ruta dentro de él. `None` es la raíz.
    fn locate(&mut self, path: &str) -> Result<Option<(usize, Volume, String)>, Failure> {
        let full = resolve(&self.current, path);
        let Some(rest) = full.strip_prefix('/') else {
            return Ok(None);
        };
        let (number, inside) = rest.split_once('/').unwrap_or((rest, ""));
        let found = number
            .parse()
            .ok()
            .and_then(|n: usize| self.volumes().get(n).copied());
        let (disk, volume) = found.ok_or(Error::NotFound)?;
        Ok(Some((disk, volume, String::from(inside))))
    }

    /// El contenido entero de un archivo pequeño.
    fn whole(&mut self, path: &str) -> Result<Vec<u8>, Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Error::IsDirectory)?;
        let (data, size) = volume.read(self.disks[disk].as_mut(), inside.as_bytes(), COPY_BYTES)?;
        match size as usize > data.len() {
            true => Err(Failure::TooBig),
            false => Ok(data),
        }
    }

    fn save(&mut self, path: &str, data: &[u8]) -> Result<(), Failure> {
        // En la raíz solo están los volúmenes: no se crea nada.
        if resolve(&self.current, path).matches('/').count() < 2 {
            return Err(Failure::ReadOnlyRoot);
        }
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        Ok(volume.write(self.disks[disk].as_mut(), inside.as_bytes(), data)?)
    }

    fn remove(&mut self, path: &str) -> Result<(), Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        Ok(volume.remove(self.disks[disk].as_mut(), inside.as_bytes())?)
    }

    fn list(&mut self, path: &str, out: &mut dyn Write) -> Result<(), Failure> {
        let Some((disk, volume, inside)) = self.locate(path)? else {
            for number in 0..self.volumes().len() {
                let _ = writeln!(out, "{number}/");
            }
            return Ok(());
        };
        let disk = self.disks[disk].as_mut();
        for entry in volume.list(disk, inside.as_bytes())? {
            let _ = match entry.directory {
                true => writeln!(out, "{}/", name(&entry.name)),
                false => writeln!(out, "{}  {}", name(&entry.name), entry.size),
            };
        }
        Ok(())
    }

    fn change(&mut self, path: &str) -> Result<(), Failure> {
        if let Some((disk, volume, inside)) = self.locate(path)? {
            volume.list(self.disks[disk].as_mut(), inside.as_bytes())?;
        }
        self.current = resolve(&self.current, path);
        Ok(())
    }

    fn cat(&mut self, path: &str, out: &mut dyn Write) -> Result<(), Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Error::IsDirectory)?;
        let disk = self.disks[disk].as_mut();
        let (data, size) = volume.read(disk, inside.as_bytes(), CAT_BYTES)?;
        for &byte in data.iter().filter(|&&b| b != b'\r') {
            let shown = match byte {
                b'\n' | b'\t' | b' '..=b'~' => char::from(byte),
                _ => '.',
            };
            let _ = out.write_char(shown);
        }
        if size as usize > CAT_BYTES {
            let _ = writeln!(out, "\n... ({size} bytes)");
        }
        Ok(())
    }

    fn copy(&mut self, from: &str, to: &str, then_remove: bool) -> Result<(), Failure> {
        // Copiar sobre sí mismo y luego borrar perdería el archivo.
        if resolve(&self.current, from).eq_ignore_ascii_case(&resolve(&self.current, to)) {
            return Ok(());
        }
        let data = self.whole(from)?;
        self.save(to, &data)?;
        match then_remove {
            true => self.remove(from),
            false => Ok(()),
        }
    }

    fn echo(&mut self, rest: &str, out: &mut dyn Write) -> Result<(), Failure> {
        let Some((text, target)) = rest.split_once('>') else {
            let _ = writeln!(out, "{rest}");
            return Ok(());
        };
        let (append, target) = match target.strip_prefix('>') {
            Some(target) => (true, target),
            None => (false, target),
        };
        let target = target.trim();
        let mut data = match append {
            true => match self.whole(target) {
                Ok(data) => data,
                Err(Failure::Fat(Error::NotFound)) => Vec::new(),
                Err(failure) => return Err(failure),
            },
            false => Vec::new(),
        };
        data.extend_from_slice(text.trim().trim_matches(['"', '\'']).as_bytes());
        data.push(b'\n');
        self.save(target, &data)
    }

    fn df(&mut self, out: &mut dyn Write) {
        let _ = writeln!(
            out,
            "{}",
            tr!("volume  disk  type   size", "volumen disco tipo   tamaño")
        );
        for (number, (disk, volume)) in self.volumes().into_iter().enumerate() {
            let size = volume.bytes() >> 20;
            let _ = writeln!(out, "/{number:<6} {disk:<5} FAT32  {size} MiB");
        }
    }

    /// Ejecuta `line`, una de las órdenes de [`crate::shell::parse`].
    pub fn run(&mut self, line: &[u8], out: &mut dyn Write) {
        let line = core::str::from_utf8(line).unwrap_or_default().trim();
        let (order, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let mut words = rest.split_whitespace();
        let (first, second) = (words.next(), words.next());
        let done = match (order, first, second) {
            ("pwd", ..) => {
                let _ = match self.current.is_empty() {
                    true => writeln!(out, "/"),
                    false => writeln!(out, "{}", self.current),
                };
                Ok(())
            }
            ("df" | "lsblk", ..) => {
                self.df(out);
                Ok(())
            }
            ("ls", path, _) => self.list(path.unwrap_or("."), out),
            ("cd", path, _) => self.change(path.unwrap_or("/")),
            ("echo", ..) => self.echo(rest, out),
            ("cat", Some(path), _) => self.cat(path, out),
            ("rm", Some(path), _) => self.remove(path),
            ("touch", Some(path), _) => match self.whole(path) {
                Err(Failure::Fat(Error::NotFound)) => self.save(path, b""),
                other => other.map(|_| ()),
            },
            ("cp", Some(from), Some(to)) => self.copy(from, to, false),
            ("mv", Some(from), Some(to)) => self.copy(from, to, true),
            _ => {
                let _ = writeln!(
                    out,
                    "{}: {order}",
                    tr!("missing operand", "falta un argumento")
                );
                Ok(())
            }
        };
        if let Err(failure) = done {
            let _ = writeln!(out, "{order}: {}", explain(failure));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fat32::tests::format;

    #[test]
    fn runs_the_commands() {
        let mut files = Files::new(alloc::vec![Box::new(format(0))]);
        let mut run = |line: &str| {
            let mut out = String::new();
            files.run(line.as_bytes(), &mut out);
            out
        };
        assert_eq!(run("ls"), "0/\n");
        assert!(run("touch a.txt").contains("read-only"));
        assert_eq!(run("cd /0"), "");
        assert_eq!(run("pwd"), "/0\n");
        assert_eq!(run("echo hello > a.txt"), "");
        assert_eq!(run("echo \"world\" >> a.txt"), "");
        assert_eq!(run("cat a.txt"), "hello\nworld\n");
        assert_eq!(run("cp a.txt b.txt"), "");
        assert_eq!(run("mv b.txt c.txt"), "");
        assert_eq!(run("mv c.txt C.TXT"), "");
        assert_eq!(run("ls /0"), "a.txt  12\nc.txt  12\n");
        assert_eq!(run("rm a.txt"), "");
        assert_eq!(run("cat a.txt"), "cat: no such file or directory\n");
        assert_eq!(run("cd .."), "");
        assert_eq!(run("pwd"), "/\n");
    }
}
