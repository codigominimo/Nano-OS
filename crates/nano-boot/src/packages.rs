//! Paquetes firmados, instalación y retirada de macromódulos. La clave pública
//! se fija al compilar.

use crate::serial::Serial;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt::Write;
use ed25519_dalek::{Signature, VerifyingKey};
use nano_kernel::install::{self, Disk, InstallError};
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};
use nano_kernel::package::{self, Package};
use nano_kernel::{fat, profile};

/// 64 cifras hexadecimales; la pone `xtask`. Sin ella no se acepta ningún paquete.
const PUBLIC_KEY: Option<&str> = option_env!("NANO_PUBLIC_KEY");

const PACKAGES: &[u8; 11] = b"PACKAGES   ";
const PROFILES: &[u8; 11] = b"PROFILES   ";
const MODEL: &[u8; 11] = b"MODEL      ";
/// Macromódulo que necesita el modelo.
const MODEL_PROFILE: &str = "ai";

fn public_key() -> Option<VerifyingKey> {
    let text = PUBLIC_KEY?.as_bytes();
    let digit = |b: u8| char::from(b).to_digit(16);
    let mut key = [0; 32];
    if text.len() != 64 {
        return None;
    }
    for (byte, pair) in key.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    VerifyingKey::from_bytes(&key).ok()
}

/// Informa de cada paquete del lote y devuelve los aceptados y cuántos no.
pub fn verify(bundle: &[u8]) -> (Vec<Package<'_>>, usize) {
    let key = public_key();
    let found = package::read_all(bundle, |data, signature| {
        key.as_ref().is_some_and(|key| {
            key.verify_strict(data, &Signature::from_bytes(signature))
                .is_ok()
        })
    });
    let (mut accepted, mut rejected) = (Vec::new(), 0);
    for package in found {
        match package {
            Ok(p) => {
                let v = p.version;
                let _ = writeln!(
                    Serial,
                    "NANO package name={} version={}.{}.{} signature=ok",
                    p.name, v.0, v.1, v.2
                );
                accepted.push(p);
            }
            Err(p) => {
                let _ = writeln!(
                    Serial,
                    "NANO package.rejected name={} reason={:?}",
                    p.name, p.reason
                );
                rejected += 1;
            }
        }
    }
    (accepted, rejected)
}

#[derive(Debug)]
enum Failure {
    RejectedPackage,
    NoPackages,
    NoDisk,
    TooBig,
    NoMemory,
    UnknownProfile,
    MissingPackage,
    MissingModel,
    NotInstalled,
    /// El detalle solo se lee al imprimirlo.
    Disk(#[allow(dead_code)] InstallError),
}

/// Contenido del volumen instalado: el lote y los macromódulos.
struct Contents<'a> {
    bundle: Vec<u8>,
    profiles: Vec<u8>,
    /// Vacío si ningún macromódulo lo usa. Prestado: no cabe en el heap.
    model: &'a [u8],
}

/// Los paquetes que piden los macromódulos, tomados de un lote verificado.
fn select<'a>(
    accepted: &[Package],
    profiles: &[&str],
    model: Option<&'a [u8]>,
) -> Result<Contents<'a>, Failure> {
    let model = if profiles.contains(&MODEL_PROFILE) {
        model.ok_or(Failure::MissingModel)?
    } else {
        &[]
    };
    let mut bundle = Vec::new();
    for name in profile::packages(profiles) {
        let package = accepted.iter().find(|p| p.name == name);
        bundle.extend_from_slice(package.ok_or(Failure::MissingPackage)?.raw);
        let _ = writeln!(Serial, "NANO install.package name={name}");
    }
    Ok(Contents {
        bundle,
        profiles: profiles.join(" ").into_bytes(),
        model,
    })
}

/// Todo o nada: un paquete dudoso aborta antes de tocar el disco.
fn all_signed(bundle: &[u8]) -> Result<Vec<Package<'_>>, Failure> {
    match verify(bundle) {
        (accepted, 0) => Ok(accepted),
        _ => Err(Failure::RejectedPackage),
    }
}

/// Reserva marcos contiguos, los presta a `use_it` y los libera.
fn with_memory(
    frames: &mut FrameAllocator,
    bytes: usize,
    use_it: impl FnOnce(&mut FrameAllocator, &mut [u8]) -> Result<usize, Failure>,
) -> Result<usize, Failure> {
    let pages = bytes.div_ceil(PAGE_SIZE as usize);
    let memory = frames.alloc_contiguous(pages).ok_or(Failure::NoMemory)?;
    // SAFETY: marcos contiguos recién reservados, mapeados y sin otro uso.
    let buffer = unsafe { core::slice::from_raw_parts_mut(memory as *mut u8, bytes) };
    let result = use_it(frames, buffer);
    for page in 0..pages as u64 {
        assert!(frames.free(memory + page * PAGE_SIZE).is_ok());
    }
    result
}

/// Compone el volumen y lo entrega a `write`.
fn with_volume(
    frames: &mut FrameAllocator,
    efi: &[u8],
    contents: &Contents,
    write: impl FnOnce(&[u8]) -> Result<usize, Failure>,
) -> Result<usize, Failure> {
    let mut files: Vec<fat::File> = Vec::new();
    for (name, data) in [
        (PACKAGES, contents.bundle.as_slice()),
        (PROFILES, contents.profiles.as_slice()),
        (MODEL, contents.model),
    ] {
        if !data.is_empty() {
            files.push((name, data));
        }
    }
    let bytes = fat::volume_bytes(efi, &files).ok_or(Failure::TooBig)?;
    with_memory(frames, bytes, |_, volume| {
        fat::write_volume(volume, efi, &files).ok_or(Failure::TooBig)?;
        write(volume)
    })
}

/// `selection` son nombres de macromódulos, o `*` para todo el lote.
fn try_install(
    frames: &mut FrameAllocator,
    disks: &mut [Box<dyn Disk>],
    efi: &[u8],
    bundle: Option<&[u8]>,
    model: Option<&[u8]>,
    selection: &[u8],
) -> Result<usize, Failure> {
    let bundle = bundle.ok_or(Failure::NoPackages)?;
    let accepted = all_signed(bundle)?;
    let contents = if selection == b"*" {
        Contents {
            bundle: bundle.to_vec(),
            profiles: Vec::new(),
            model: model.unwrap_or_default(),
        }
    } else {
        let profiles = profile::parse(selection).ok_or(Failure::UnknownProfile)?;
        select(&accepted, &profiles, model)?
    };
    // El primer disco vacío.
    with_volume(frames, efi, &contents, |volume| {
        let mut last = Failure::NoDisk;
        for (index, disk) in disks.iter_mut().enumerate() {
            match install::install(disk.as_mut(), volume) {
                Ok(()) => return Ok(index),
                Err(error) => {
                    let _ = writeln!(Serial, "NANO install.skipped disk={index} {error:?}");
                    last = Failure::Disk(error);
                }
            }
        }
        Err(last)
    })
}

/// Quita un macromódulo del primer disco instalado. Conserva su kernel y los
/// paquetes que sigan haciendo falta.
fn try_remove(
    frames: &mut FrameAllocator,
    disks: &mut [Box<dyn Disk>],
    name: &[u8],
) -> Result<usize, Failure> {
    let (index, sectors) = disks
        .iter_mut()
        .enumerate()
        .find_map(|(i, disk)| Some((i, install::installed(disk.as_mut()).ok()?)))
        .ok_or(Failure::NotInstalled)?;
    let disk = disks[index].as_mut();
    let bytes = usize::try_from(sectors)
        .ok()
        .and_then(|s| s.checked_mul(install::SECTOR))
        .ok_or(Failure::TooBig)?;
    with_memory(frames, bytes, |frames, old| {
        disk.read(install::PARTITION_START, old)
            .map_err(|e| Failure::Disk(e.into()))?;
        let efi = fat::read(old, b"BOOTX64 EFI").ok_or(Failure::NotInstalled)?;
        let mut profiles = fat::read(old, PROFILES)
            .and_then(profile::parse)
            .ok_or(Failure::UnknownProfile)?;
        let before = profiles.len();
        profiles.retain(|p| p.as_bytes() != name.trim_ascii());
        if profiles.len() == before {
            return Err(Failure::UnknownProfile);
        }
        let bundle = fat::read(old, PACKAGES).ok_or(Failure::NoPackages)?;
        let model = fat::read(old, MODEL);
        let contents = select(&all_signed(bundle)?, &profiles, model)?;
        with_volume(frames, efi, &contents, |volume| {
            install::rewrite(disk, volume).map_err(Failure::Disk)?;
            Ok(index)
        })
    })
}

pub fn install(
    frames: &mut FrameAllocator,
    disks: &mut [Box<dyn Disk>],
    efi: &[u8],
    bundle: Option<&[u8]>,
    model: Option<&[u8]>,
    selection: &[u8],
) {
    let _ = match try_install(frames, disks, efi, bundle, model, selection) {
        Ok(index) => writeln!(Serial, "NANO install=ok disk={index}"),
        Err(failure) => writeln!(Serial, "NANO install=failed {failure:?}"),
    };
}

pub fn remove(frames: &mut FrameAllocator, disks: &mut [Box<dyn Disk>], name: &[u8]) {
    let _ = match try_remove(frames, disks, name) {
        Ok(index) => writeln!(Serial, "NANO remove=ok disk={index}"),
        Err(failure) => writeln!(Serial, "NANO remove=failed {failure:?}"),
    };
}
