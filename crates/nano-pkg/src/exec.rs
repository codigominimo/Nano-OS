//! Qué ejecutables se admiten como aplicación.

use crate::elf::{self, Image, Segment};
use alloc::vec::Vec;
use nano_abi::{APP_ABI, APP_ABI_MIN, tr, user_base};

/// Hasta dónde llega la imagen de una aplicación en su espacio de direcciones:
/// ahí empieza la pantalla. La memoria la pone la máquina.
pub const MAX_IMAGE: u64 = 256 << 20;
const PAGE_SIZE: u64 = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    /// No es un ELF64 estático para esta arquitectura.
    Format,
    /// No dice con qué ABI se compiló.
    NoAbi,
    Abi(u32),
    /// Segmentos o entrada fuera de las reglas.
    Layout,
}

impl core::fmt::Display for Reject {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Reject::Format => f.write_str(tr!(
                "not a program for this machine",
                "no es un programa para esta máquina"
            )),
            Reject::NoAbi => f.write_str(tr!(
                "not a Nano OS application",
                "no es una aplicación de Nano OS"
            )),
            Reject::Abi(version) => {
                let text = tr!("incompatible ABI version", "versión de ABI incompatible");
                write!(f, "{text} {version}")
            }
            Reject::Layout => f.write_str(tr!("invalid executable", "ejecutable no válido")),
        }
    }
}

/// El punto de entrada y los segmentos cargables, si el ejecutable de `total`
/// bytes cumple el subconjunto de ELF que se admite. `head` es su principio;
/// `read(desde, cuántos)` da lo que haga falta de más allá. La base de usuario
/// es la de `machine`, no la del equipo que comprueba.
pub fn check_head(
    head: &[u8],
    total: u64,
    machine: u16,
    read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>,
) -> Result<(u64, Vec<Segment>), Reject> {
    let image = elf::executable(head, machine).ok_or(Reject::Format)?;
    let mut abi = None;
    for note in image.notes() {
        // Una nota son unas decenas de bytes.
        let length = usize::try_from(note.file_size.min(4096)).map_err(|_| Reject::Format)?;
        let data = read(note.file_offset, length).ok_or(Reject::Format)?;
        abi = abi.or_else(|| {
            let value = elf::note_in(&data, b"NanoOS\0", 1)?;
            Some(u32::from_le_bytes(value.try_into().ok()?))
        });
    }
    let abi = abi.ok_or(Reject::NoAbi)?;
    if !(APP_ABI_MIN..=APP_ABI).contains(&abi) {
        return Err(Reject::Abi(abi));
    }
    let base = user_base(machine == elf::X86_64);
    let mut entry_runs = false;
    let mut segments = Vec::new();
    for segment in image.segments().filter(|s| s.size > 0) {
        let start = segment.address.checked_sub(base);
        let end = start.and_then(|s| s.checked_add(segment.size));
        let stored = segment.file_size.min(segment.size);
        if !segment.address.is_multiple_of(PAGE_SIZE)
            || end.is_none_or(|end| end > MAX_IMAGE)
            || (segment.write && segment.execute)
            || segment
                .file_offset
                .checked_add(stored)
                .is_none_or(|end| end > total)
        {
            return Err(Reject::Layout);
        }
        let inside = image.entry.checked_sub(segment.address);
        entry_runs |= segment.execute && inside.is_some_and(|at| at < segment.size);
        segments.push(segment);
    }
    match entry_runs {
        true => Ok((image.entry, segments)),
        false => Err(Reject::Layout),
    }
}

/// El ejecutable entero, ya comprobado.
pub fn check(file: &[u8], machine: u16) -> Result<Image<'_>, Reject> {
    let mut read = |from: u64, length: usize| {
        let from = usize::try_from(from).ok()?;
        Some(file.get(from..from.checked_add(length)?)?.to_vec())
    };
    check_head(file, file.len() as u64, machine, &mut read)?;
    elf::executable(file, machine).ok_or(Reject::Format)
}
