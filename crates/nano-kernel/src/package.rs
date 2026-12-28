//! Paquetes locales firmados. Un paquete es `NANOPKG1`, nombre (16 bytes),
//! versión (tres u16), arquitectura (u16), longitud (u32), contenido y firma de
//! 64 bytes sobre todo lo anterior. Un lote es la concatenación de paquetes.
//!
//! La comprobación de la firma la aporta quien llama.

use crate::module::Version;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"NANOPKG1";
pub const HEADER_BYTES: usize = 36;
pub const SIGNATURE_BYTES: usize = 64;
pub const ARCH_X86_64: u16 = 1;
/// Controlador para el kernel x86-64. La marca va firmada: un programa no puede
/// hacerse pasar por controlador.
pub const ARCH_X86_64_DRIVER: u16 = 0x0101;
/// Kernel x86-64: su contenido es la versión de las dos ABI (dos u16) y la
/// aplicación UEFI.
pub const ARCH_X86_64_KERNEL: u16 = 0x0102;
/// Programas de ARM64 y RISC-V.
pub const ARCH_AARCH64: u16 = 0x0200;
pub const ARCH_RISCV64: u16 = 0x0300;
pub const ARCH_AARCH64_DRIVER: u16 = 0x0201;
pub const ARCH_RISCV64_DRIVER: u16 = 0x0301;
/// Firmware de un dispositivo: datos, no código del kernel.
pub const ARCH_FIRMWARE: u16 = 0x0400;
const MAX_PACKAGES: usize = 16;

/// Un único paquete de controlador de la arquitectura `arch`.
pub fn driver(
    data: &[u8],
    arch: u16,
    verify: impl Fn(&[u8], &[u8; SIGNATURE_BYTES]) -> bool,
) -> Result<Package<'_>, Reason> {
    let raw = split(data)
        .filter(|r| r.rest.is_empty())
        .ok_or(Reason::Format)?;
    let half = |at: usize| u16::from_le_bytes([raw.signed[at], raw.signed[at + 1]]);
    // Nada del contenido se interpreta antes de comprobar la firma.
    if !verify(raw.signed, raw.signature) {
        return Err(Reason::Signature);
    }
    if half(30) != arch {
        return Err(Reason::Arch);
    }
    Ok(Package {
        name: raw.name,
        version: Version(half(24), half(26), half(28)),
        data: &raw.signed[HEADER_BYTES..],
        driver: true,
        raw: data,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct Package<'a> {
    pub name: &'a str,
    pub version: Version,
    pub data: &'a [u8],
    /// Se carga en el kernel; si no, se ejecuta como proceso.
    pub driver: bool,
    /// El paquete entero, con su firma.
    pub raw: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reason {
    /// El lote está truncado o no es un paquete; no se sigue leyendo.
    Format,
    Signature,
    Arch,
    Duplicate,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Rejected<'a> {
    /// `?` si el nombre no es legible.
    pub name: &'a str,
    pub reason: Reason,
}

fn readable(field: &[u8]) -> Option<&str> {
    let name = field.split(|&b| b == 0).next()?;
    let plain = |b: &u8| b.is_ascii_alphanumeric() || *b == b'-';
    (!name.is_empty() && name.iter().all(plain))
        .then(|| core::str::from_utf8(name).ok())
        .flatten()
}

struct Raw<'a> {
    name: &'a str,
    signed: &'a [u8],
    signature: &'a [u8; SIGNATURE_BYTES],
    rest: &'a [u8],
}

/// Separa el primer paquete del resto del lote.
fn split(bundle: &[u8]) -> Option<Raw<'_>> {
    let header = bundle.get(..HEADER_BYTES)?;
    if !header.starts_with(MAGIC) {
        return None;
    }
    let name = readable(&header[8..24])?;
    let length = u32::from_le_bytes(*header[32..].first_chunk()?) as usize;
    let end = HEADER_BYTES.checked_add(length)?;
    let signed = bundle.get(..end)?;
    let signature = bundle.get(end..)?.first_chunk()?;
    Some(Raw {
        name,
        signed,
        signature,
        rest: &bundle[end + SIGNATURE_BYTES..],
    })
}

/// Arquitectura que declara un paquete ya separado.
fn arch_of(raw: &Raw) -> u16 {
    u16::from_le_bytes([raw.signed[30], raw.signed[31]])
}

/// Los paquetes de un lote, enteros y sin verificar: quien los use comprueba la
/// firma.
fn each(mut bundle: &[u8]) -> impl Iterator<Item = (&str, u16, &[u8])> {
    core::iter::from_fn(move || {
        let raw = split(bundle)?;
        let whole = &bundle[..bundle.len() - raw.rest.len()];
        bundle = raw.rest;
        Some((raw.name, arch_of(&raw), whole))
    })
}

/// El paquete `name` de la arquitectura `arch`, sin verificar.
pub fn find<'a>(bundle: &'a [u8], name: &str, arch: u16) -> Option<&'a [u8]> {
    each(bundle)
        .find(|&(found, of, _)| found == name && of == arch)
        .map(|(_, _, whole)| whole)
}

/// Copia en `out` los paquetes de `first` y, de `second`, los que no estén ya.
/// Devuelve lo que ocupan, o `None` si no caben.
pub fn merge(first: &[u8], second: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut length = 0;
    let others = each(second).filter(|&(name, arch, _)| find(first, name, arch).is_none());
    for (_, _, whole) in each(first).chain(others) {
        out.get_mut(length..length + whole.len())?
            .copy_from_slice(whole);
        length += whole.len();
    }
    Some(length)
}

/// Revisa cada paquete del lote. `verify` recibe la parte firmada y la firma.
pub fn read_all<'a>(
    mut bundle: &'a [u8],
    verify: impl Fn(&[u8], &[u8; SIGNATURE_BYTES]) -> bool,
) -> Vec<Result<Package<'a>, Rejected<'a>>> {
    let mut found: Vec<Result<Package, Rejected>> = Vec::new();
    while !bundle.is_empty() {
        let whole = bundle;
        let Some(Raw {
            name,
            signed,
            signature,
            rest,
        }) = split(bundle).filter(|_| found.len() < MAX_PACKAGES)
        else {
            found.push(Err(Rejected {
                name: "?",
                reason: Reason::Format,
            }));
            break;
        };
        let half = |at: usize| u16::from_le_bytes([signed[at], signed[at + 1]]);
        // Nada del contenido se interpreta antes de comprobar la firma.
        let reason = if !verify(signed, signature) {
            Some(Reason::Signature)
        } else if ![ARCH_X86_64, ARCH_X86_64_DRIVER].contains(&half(30)) {
            Some(Reason::Arch)
        } else if found
            .iter()
            .any(|p| p.as_ref().is_ok_and(|p| p.name == name))
        {
            Some(Reason::Duplicate)
        } else {
            None
        };
        found.push(match reason {
            Some(reason) => Err(Rejected { name, reason }),
            None => Ok(Package {
                name,
                version: Version(half(24), half(26), half(28)),
                data: &signed[HEADER_BYTES..],
                driver: half(30) == ARCH_X86_64_DRIVER,
                raw: &whole[..whole.len() - rest.len()],
            }),
        });
        bundle = rest;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Firma" de prueba: la suma de lo firmado.
    fn sign(data: &[u8]) -> [u8; SIGNATURE_BYTES] {
        [data.iter().fold(0_u8, |s, b| s.wrapping_add(*b)); SIGNATURE_BYTES]
    }

    fn package(name: &str, arch: u16, data: &[u8]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let mut field = [0; 16];
        field[..name.len()].copy_from_slice(name.as_bytes());
        out.extend(field);
        for part in [1, 2, 3, arch] {
            out.extend(u16::to_le_bytes(part));
        }
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out.extend(sign(&out));
        out
    }

    fn check(bundle: &[u8]) -> Vec<Result<Package<'_>, Rejected<'_>>> {
        read_all(bundle, |data, signature| *signature == sign(data))
    }

    fn reason(bundle: &[u8]) -> Vec<Option<Reason>> {
        check(bundle)
            .into_iter()
            .map(|p| p.err().map(|e| e.reason))
            .collect()
    }

    #[test]
    fn accepts_signed_packages() {
        let bundle = [package("uno", 1, b"abc"), package("dos", 1, b"")].concat();
        let found = check(&bundle);
        let first = Package {
            name: "uno",
            version: Version(1, 2, 3),
            data: b"abc",
            driver: false,
            raw: &bundle[..HEADER_BYTES + 3 + SIGNATURE_BYTES],
        };
        assert_eq!(found[0], Ok(first));
        assert_eq!(found.len(), 2);
        assert!(found[1].is_ok());
    }

    #[test]
    fn rejects_tampering_wrong_arch_and_duplicates() {
        let mut altered = package("uno", 1, b"abc");
        altered[HEADER_BYTES] ^= 1;
        let bundle = [
            altered,
            package("dos", 2, b"x"),
            package("tres", 1, b"x"),
            package("tres", 1, b"y"),
        ]
        .concat();
        assert_eq!(
            reason(&bundle),
            [
                Some(Reason::Signature),
                Some(Reason::Arch),
                None,
                Some(Reason::Duplicate)
            ]
        );
    }

    #[test]
    fn opens_one_driver_of_the_wanted_arch() {
        let verify = |data: &[u8], signature: &[u8; 64]| *signature == sign(data);
        let good = package("uno", ARCH_RISCV64_DRIVER, b"abc");
        assert!(driver(&good, ARCH_RISCV64_DRIVER, verify).is_ok());
        let other = driver(&good, ARCH_AARCH64_DRIVER, verify);
        assert_eq!(other, Err(Reason::Arch));
        let double = [good.clone(), good].concat();
        let both = driver(&double, ARCH_RISCV64_DRIVER, verify);
        assert_eq!(both, Err(Reason::Format));
    }

    #[test]
    fn stops_at_damaged_data() {
        let good = package("uno", 1, b"abc");
        let mut cut = good.clone();
        cut.extend(&good[..50]);
        assert_eq!(reason(&cut), [None, Some(Reason::Format)]);
        let mut long = good.clone();
        long[32] = 0xFF;
        assert_eq!(reason(&long), [Some(Reason::Format)]);
        assert_eq!(reason(b"basura"), [Some(Reason::Format)]);
    }

    #[test]
    fn merges_without_repeating() {
        // Cabecera, contenido y firma; aquí no se verifican.
        fn one(name: u8, arch: u16, byte: u8) -> Vec<u8> {
            let mut out = MAGIC.to_vec();
            out.push(name);
            out.resize(30, 0);
            out.extend(arch.to_le_bytes());
            out.extend(1_u32.to_le_bytes());
            out.push(byte);
            out.resize(out.len() + SIGNATURE_BYTES, 0);
            out
        }
        let first = one(b'a', 1, 1);
        let second = [one(b'a', 1, 2), one(b'b', 1, 3)].concat();
        let mut out = [0; 512];
        let length = merge(&first, &second, &mut out).unwrap();
        let out = &out[..length];
        assert_eq!(out, [first.clone(), one(b'b', 1, 3)].concat());
        assert_eq!(find(out, "a", 1), Some(&first[..]));
        assert_eq!(find(out, "a", 2), None);
        assert_eq!(merge(&first, &second, &mut [0; 8]), None);
    }
}
