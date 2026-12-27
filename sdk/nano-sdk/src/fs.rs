//! Lectura del árbol de archivos: la raíz `/` contiene los volúmenes `/0`,
//! `/1`… Las rutas son absolutas. Hace falta declarar `files.read` en el
//! manifiesto e instalar la aplicación: sin eso, [`Error::Denied`].

use crate::{Error, sys};
use nano_abi::{LIST_BYTES, PATH_BYTES, call};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub is_dir: bool,
    pub size: u64,
}

fn request(number: u64, path: &str, skip: u64, buffer: &mut [u8]) -> Result<u64, Error> {
    if path.len() > PATH_BYTES {
        return Err(Error::TooBig);
    }
    let length = path.len() as u64 | (skip << 32);
    let (from, to) = (path.as_ptr() as u64, buffer.as_mut_ptr() as u64);
    // SAFETY: la ruta es legible y el búfer, escribible y del tamaño que pide
    // la llamada.
    let result = unsafe { sys::call(number, from, length, to) };
    match result <= buffer.len() as u64 {
        true => Ok(result),
        false => Err(Error::from_code(result)),
    }
}

/// Clase y tamaño de `path`.
pub fn metadata(path: &str) -> Result<Metadata, Error> {
    let mut answer = [0; 16];
    request(call::STAT, path, 0, &mut answer)?;
    let (kind, size) = answer.split_at(8);
    Ok(Metadata {
        is_dir: kind.iter().any(|&b| b != 0),
        size: u64::from_le_bytes(size.try_into().unwrap_or_default()),
    })
}

/// Llama a `each` con cada entrada de la carpeta `path`, en el orden del disco.
pub fn read_dir(path: &str, mut each: impl FnMut(Entry)) -> Result<(), Error> {
    let mut buffer = [0; LIST_BYTES];
    let mut skip = 0;
    loop {
        let length = request(call::LIST, path, skip, &mut buffer)? as usize;
        if length == 0 {
            return Ok(());
        }
        let text = core::str::from_utf8(&buffer[..length]).map_err(|_| Error::Io)?;
        for line in text.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(kind), Some(size), Some(name)) = (parts.next(), parts.next(), parts.next())
            else {
                return Err(Error::Io);
            };
            each(Entry {
                name,
                is_dir: kind == "d",
                size: size.parse().unwrap_or(0),
            });
            skip += 1;
        }
    }
}
