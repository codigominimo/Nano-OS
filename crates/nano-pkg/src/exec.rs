//! Qué ejecutables se admiten como aplicación.

use crate::elf::{self, Image};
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

/// La versión de ABI que anota el ejecutable.
pub fn abi(image: &Image) -> Option<u32> {
    let note = image.note(b"NanoOS\0", 1)?;
    Some(u32::from_le_bytes(note.try_into().ok()?))
}

/// El ejecutable, si cumple el subconjunto de ELF que se admite. La base de
/// usuario es la de `machine`, no la del equipo que comprueba.
pub fn check(file: &[u8], machine: u16) -> Result<Image<'_>, Reject> {
    let image = elf::executable(file, machine).ok_or(Reject::Format)?;
    let abi = abi(&image).ok_or(Reject::NoAbi)?;
    if !(APP_ABI_MIN..=APP_ABI).contains(&abi) {
        return Err(Reject::Abi(abi));
    }
    let base = user_base(machine == elf::X86_64);
    let mut entry_runs = false;
    for segment in image.segments().filter(|s| s.size > 0) {
        let start = segment.address.checked_sub(base);
        let end = start.and_then(|s| s.checked_add(segment.size));
        if !segment.address.is_multiple_of(PAGE_SIZE)
            || end.is_none_or(|end| end > MAX_IMAGE)
            || (segment.write && segment.execute)
            || image.content(segment).is_none()
        {
            return Err(Reject::Layout);
        }
        let inside = image.entry.checked_sub(segment.address);
        entry_runs |= segment.execute && inside.is_some_and(|at| at < segment.size);
    }
    match entry_runs {
        true => Ok(image),
        false => Err(Reject::Layout),
    }
}
