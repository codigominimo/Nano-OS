//! El árbol de archivos: la raíz `/` contiene los volúmenes `/0`,
//! `/1`… Las rutas son absolutas. Leer pide `files.read` y escribir
//! `files.write` en el manifiesto, con la aplicación instalada: sin eso,
//! [`Error::Denied`]. No se puede escribir en `EFI`, `N/etc` ni `N/nano`.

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

fn transfer(number: u64, path: &str, data: u64, length: usize, offset: u64) -> Result<u64, Error> {
    if path.len() > PATH_BYTES {
        return Err(Error::TooBig);
    }
    let request = [data, length as u64, offset];
    let (from, size) = (path.as_ptr() as u64, path.len() as u64);
    // SAFETY: la ruta y la petición son legibles; quien llama garantiza que
    // `data` vale para `length` bytes en el sentido de la llamada.
    let result = unsafe { sys::call(number, from, size, request.as_ptr() as u64) };
    match result <= length as u64 {
        true => Ok(result),
        false => Err(Error::from_code(result)),
    }
}

/// Copia en `buffer` lo que hay en `path` desde `offset` y dice cuánto; 0 es
/// el final del archivo.
pub fn read(path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, Error> {
    let to = buffer.as_mut_ptr() as u64;
    transfer(call::READ_FILE, path, to, buffer.len(), offset).map(|n| n as usize)
}

/// Crea `path` con `data`, o sustituye todo su contenido.
pub fn write(path: &str, data: &[u8]) -> Result<(), Error> {
    let from = data.as_ptr() as u64;
    transfer(call::WRITE_FILE, path, from, data.len(), 0).map(|_| ())
}

/// Añade `data` al final de `path`, o lo crea con ello.
pub fn append(path: &str, data: &[u8]) -> Result<(), Error> {
    let from = data.as_ptr() as u64;
    transfer(call::APPEND_FILE, path, from, data.len(), 0).map(|_| ())
}

/// Borra un archivo o una carpeta vacía.
pub fn remove(path: &str) -> Result<(), Error> {
    transfer(call::REMOVE, path, 0, 0, 0).map(|_| ())
}

/// Crea la carpeta `path`. Solo en volúmenes FAT32; en los demás,
/// [`Error::Unsupported`].
pub fn create_dir(path: &str) -> Result<(), Error> {
    transfer(call::MKDIR, path, 0, 0, 0).map(|_| ())
}
