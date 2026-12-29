//! Paquetes firmados, instalación y retirada de macromódulos. La clave pública
//! se fija al compilar.

use crate::Exclusive;
use crate::serial::Serial;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use ed25519_dalek::{Signature, VerifyingKey};
use nano_kernel::catalog::{self, Catalog, Item};
use nano_kernel::install::{self, Disk, InstallError};
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};
use nano_kernel::module::{Arch, Kind, Version};
use nano_kernel::net_client::FetchError;
use nano_kernel::netcfg::NetError;
use nano_kernel::package::{self, Package};
use nano_kernel::{fat, pci};

/// 64 cifras hexadecimales; la pone `xtask`. Sin ella no se acepta ningún paquete.
const PUBLIC_KEY: Option<&str> = option_env!("NANO_PUBLIC_KEY");

pub const PACKAGES: &[u8; 11] = b"PACKAGES   ";
pub const PROFILES: &[u8; 11] = b"PROFILES   ";
pub const CATALOG: &[u8; 11] = b"CATALOG    ";
pub const DRIVERS: &[u8; 11] = b"DRIVERS    ";
pub const MODEL: &[u8; 11] = b"MODEL      ";
/// Presente en los sistemas que acaban en la consola: `console` o `desktop`.
pub const SESSION: &[u8; 11] = b"SESSION    ";
/// Versión del kernel instalado: tres u16.
pub const KERNEL: &[u8; 11] = b"KERNEL     ";

/// La versión de este kernel, como la guarda el disco.
pub fn own_version() -> [u8; 6] {
    version_bytes(Version(
        env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0),
        env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0),
        env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0),
    ))
}

pub fn version_bytes(version: Version) -> [u8; 6] {
    let [a, b] = version.0.to_le_bytes();
    let [c, d] = version.1.to_le_bytes();
    let [e, f] = version.2.to_le_bytes();
    [a, b, c, d, e, f]
}

/// Los discos anteriores no la guardan: tienen la primera.
pub fn read_version(file: &[u8]) -> Version {
    match *file {
        [a, b, c, d, e, f] => Version(
            u16::from_le_bytes([a, b]),
            u16::from_le_bytes([c, d]),
            u16::from_le_bytes([e, f]),
        ),
        _ => Version(0, 1, 0),
    }
}

/// El kernel publicado: su versión y la aplicación UEFI. Falla si usa unas
/// ABI distintas de las de este medio, que no sabría elegirle los paquetes.
pub fn kernel(data: &[u8]) -> Result<(Version, &[u8]), Failure> {
    let key = public_key();
    let found = package::driver(data, package::ARCH_X86_64_KERNEL, |data, signature| {
        key.as_ref().is_some_and(|key| {
            key.verify_strict(data, &Signature::from_bytes(signature))
                .is_ok()
        })
    })
    .map_err(|_| Failure::RejectedPackage)?;
    let (abi, efi) = found
        .data
        .split_first_chunk::<4>()
        .filter(|_| found.name == "kernel")
        .ok_or(Failure::WrongPackage)?;
    let programs = u16::from_le_bytes([abi[0], abi[1]]);
    let drivers = u16::from_le_bytes([abi[2], abi[3]]);
    if programs != nano_abi::VERSION as u16 || drivers != nano_driver::VERSION as u16 {
        return Err(Failure::NewerMedium);
    }
    Ok((found.version, efi))
}
/// Módulo que necesita el modelo.
pub const MODEL_MODULE: &str = "storyteller";

/// El modelo que trae el medio. Se guarda al arrancar.
static MODEL_DATA: Exclusive<Option<&[u8]>> = Exclusive(UnsafeCell::new(None));

pub fn set_model(model: Option<&'static [u8]>) {
    // SAFETY: una sola CPU y sin otra referencia viva.
    unsafe { *MODEL_DATA.0.get() = model };
}

pub fn model() -> Option<&'static [u8]> {
    // SAFETY: copia de una referencia compartida.
    unsafe { *MODEL_DATA.0.get() }
}

/// Si `signature` es de la clave con la que se compiló el kernel.
pub fn signed(data: &[u8], signature: &[u8; 64]) -> bool {
    public_key().is_some_and(|key| {
        key.verify_strict(data, &Signature::from_bytes(signature))
            .is_ok()
    })
}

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
pub enum Failure {
    RejectedPackage,
    NoPackages,
    NoDisk,
    TooBig,
    NoMemory,
    UnknownProfile,
    BadCatalog,
    MissingDriver,
    NoNetwork,
    NoRepository,
    Network(#[allow(dead_code)] FetchError),
    Resolve(#[allow(dead_code)] NetError),
    WrongPackage,
    Plan(#[allow(dead_code)] catalog::Error),
    MissingPackage,
    MissingModel,
    NotInstalled,
    /// El medio no trae el cargador.
    NoLoader,
    /// El kernel publicado necesita un medio de instalación más nuevo.
    NewerMedium,
    /// El repositorio ofrece algo más antiguo que lo instalado.
    Downgrade,
    /// El detalle solo se lee al imprimirlo.
    Disk(#[allow(dead_code)] InstallError),
}

/// Contenido del volumen instalado.
pub struct Contents<'a> {
    pub bundle: &'a [u8],
    /// Catálogo firmado: hace falta para retirar módulos sin conexión.
    pub catalog: &'a [u8],
    /// Lo elegido: macromódulos o módulos, separados por espacios.
    pub profiles: Vec<u8>,
    /// Vacía si ningún perfil elegido abre nada.
    pub session: &'static str,
    /// Vacío si ningún módulo lo usa. Prestado: no cabe en el heap.
    pub model: &'a [u8],
    /// Paquetes de controladores que el disco carga al arrancar.
    pub drivers: &'a [u8],
    /// Versión del kernel que se escribe, ver `version_bytes`.
    pub kernel: [u8; 6],
}

/// Comprueba la firma de un catálogo y lo lee.
pub fn catalog(data: &[u8]) -> Result<Catalog, Failure> {
    let (text, signature) = catalog::split_signed(data).ok_or(Failure::BadCatalog)?;
    let signed = public_key().is_some_and(|key| {
        key.verify_strict(text, &Signature::from_bytes(signature))
            .is_ok()
    });
    if !signed || !text.starts_with(catalog::HEADER.as_bytes()) {
        return Err(Failure::BadCatalog);
    }
    let text = core::str::from_utf8(text).map_err(|_| Failure::BadCatalog)?;
    catalog::parse(text).map_err(Failure::Plan)
}

pub fn plan<'c>(
    catalog: &'c Catalog,
    selection: &[&str],
    devices: &[pci::Device],
) -> Result<Vec<&'c Item>, Failure> {
    catalog
        .plan(
            selection,
            devices,
            Arch::X86_64,
            nano_abi::VERSION as u16,
            nano_driver::VERSION as u16,
        )
        .map_err(Failure::Plan)
}

fn names(text: &[u8]) -> Result<Vec<&str>, Failure> {
    let text = core::str::from_utf8(text).map_err(|_| Failure::UnknownProfile)?;
    Ok(text.split_whitespace().collect())
}

/// Los paquetes que pide la selección, tomados de un lote verificado.
fn select(
    accepted: &[Package],
    catalog: &Catalog,
    selection: &[&str],
) -> Result<(Vec<u8>, bool), Failure> {
    let mut bundle = Vec::new();
    let mut needs_model = false;
    let programs = |i: &&&Item| !i.builtin && i.manifest.kind != Kind::Driver;
    for item in plan(catalog, selection, &[])?.iter().filter(programs) {
        let (name, version) = (item.manifest.name, item.manifest.version);
        let package = accepted
            .iter()
            .find(|p| p.name == name && p.version == version);
        bundle.extend_from_slice(package.ok_or(Failure::MissingPackage)?.raw);
        needs_model |= name == MODEL_MODULE;
        let _ = writeln!(Serial, "NANO install.package name={name}");
    }
    Ok((bundle, needs_model))
}

/// Todo o nada: un paquete dudoso aborta antes de tocar el disco.
pub fn all_signed(bundle: &[u8]) -> Result<Vec<Package<'_>>, Failure> {
    match verify(bundle) {
        (accepted, 0) => Ok(accepted),
        _ => Err(Failure::RejectedPackage),
    }
}

/// Reserva marcos contiguos, los presta a `use_it` y los libera.
pub fn with_memory(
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
        (PACKAGES, contents.bundle),
        (CATALOG, contents.catalog),
        (DRIVERS, contents.drivers),
        (PROFILES, contents.profiles.as_slice()),
        (MODEL, contents.model),
        (KERNEL, contents.kernel.as_slice()),
        (SESSION, contents.session.as_bytes()),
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

/// El primer disco instalado por nosotros y dónde está su sistema.
pub fn find_installed(disks: &mut [Box<dyn Disk>]) -> Result<(usize, (u64, u64)), Failure> {
    disks
        .iter_mut()
        .enumerate()
        .find_map(|(i, disk)| Some((i, install::installed(disk.as_mut()).ok()?)))
        .ok_or(Failure::NotInstalled)
}

/// Lee el sistema entero y la presta a `use_it`.
pub fn with_partition(
    frames: &mut FrameAllocator,
    disk: &mut dyn Disk,
    (first, sectors): (u64, u64),
    use_it: impl FnOnce(&mut FrameAllocator, &mut dyn Disk, &[u8]) -> Result<usize, Failure>,
) -> Result<usize, Failure> {
    let bytes = usize::try_from(sectors)
        .ok()
        .and_then(|s| s.checked_mul(install::SECTOR))
        .ok_or(Failure::TooBig)?;
    with_memory(frames, bytes, |frames, old| {
        disk.read(first, old).map_err(|e| Failure::Disk(e.into()))?;
        use_it(frames, disk, old)
    })
}

/// Actualiza un disco instalado: deja el sistema nuevo a prueba o, si el disco
/// no lo admite, sustituye el que hay.
pub fn update_disk(
    frames: &mut FrameAllocator,
    disk: &mut dyn Disk,
    efi: &[u8],
    contents: &Contents,
) -> Result<(), Failure> {
    with_volume(frames, efi, contents, |volume| {
        if !install::stage(disk, volume).map_err(Failure::Disk)? {
            install::rewrite(disk, volume).map_err(Failure::Disk)?;
        }
        Ok(0)
    })
    .map(drop)
}

/// El sistema a prueba llegó hasta aquí: se queda.
pub fn confirm_update(disks: &mut [Box<dyn Disk>]) {
    for (index, disk) in disks.iter_mut().enumerate() {
        match install::confirm(disk.as_mut()) {
            Ok(true) => {
                let _ = writeln!(Serial, "NANO update.confirmed disk={index}");
                return;
            }
            Ok(false) | Err(InstallError::NotInstalled) => {}
            Err(error) => {
                let _ = writeln!(Serial, "NANO update.unconfirmed disk={index} {error:?}");
            }
        }
    }
}

/// Sustituye el volumen de un disco instalado.
pub fn rewrite_disk(
    frames: &mut FrameAllocator,
    disk: &mut dyn Disk,
    efi: &[u8],
    contents: &Contents,
) -> Result<(), Failure> {
    with_volume(frames, efi, contents, |volume| {
        install::rewrite(disk, volume).map_err(Failure::Disk)?;
        Ok(0)
    })
    .map(drop)
}

/// Instala en un disco vacío.
pub fn write_disk(
    frames: &mut FrameAllocator,
    disk: &mut dyn Disk,
    efi: &[u8],
    loader: Option<&[u8]>,
    contents: &Contents,
    format: install::Format,
) -> Result<(), Failure> {
    let loader = loader.ok_or(Failure::NoLoader)?;
    let bytes = fat::volume_bytes(loader, &[]).ok_or(Failure::TooBig)?;
    with_volume(frames, efi, contents, |system| {
        // El cargador, en su propio volumen.
        let mut boot = alloc::vec![0; bytes];
        fat::write_volume(&mut boot, loader, &[]).ok_or(Failure::TooBig)?;
        install::install_slots(disk, &boot, system, format).map_err(Failure::Disk)?;
        Ok(0)
    })
    .map(drop)
}

/// Instalación sin preguntas. `selection` son macromódulos o módulos, o `*`
/// para todo el lote.
/// El kernel que se instala y el cargador que lo arranca.
pub type Images<'a> = (&'a [u8], Option<&'a [u8]>);

fn try_install(
    frames: &mut FrameAllocator,
    disks: &mut [Box<dyn Disk>],
    (efi, loader): Images,
    bundle: Option<&[u8]>,
    published: Option<&[u8]>,
    drivers: &[u8],
    selection: &[u8],
) -> Result<usize, Failure> {
    let bundle = bundle.ok_or(Failure::NoPackages)?;
    let accepted = all_signed(bundle)?;
    let selected;
    let contents = if selection == b"*" {
        Contents {
            bundle,
            catalog: &[],
            profiles: Vec::new(),
            session: "",
            model: model().unwrap_or_default(),
            drivers,
            kernel: own_version(),
        }
    } else {
        let published = published.ok_or(Failure::BadCatalog)?;
        let names = names(selection)?;
        let needs_model;
        let parsed = catalog(published)?;
        (selected, needs_model) = select(&accepted, &parsed, &names)?;
        Contents {
            bundle: &selected,
            catalog: published,
            profiles: names.join(" ").into_bytes(),
            session: parsed.session(&names).unwrap_or_default(),
            model: if needs_model {
                model().ok_or(Failure::MissingModel)?
            } else {
                &[]
            },
            drivers,
            kernel: own_version(),
        }
    };
    // El primer disco vacío.
    let mut last = Failure::NoDisk;
    for (index, disk) in disks.iter_mut().enumerate() {
        match write_disk(
            frames,
            disk.as_mut(),
            efi,
            loader,
            &contents,
            install::Format::default(),
        ) {
            Ok(()) => return Ok(index),
            Err(Failure::Disk(error)) => {
                let _ = writeln!(Serial, "NANO install.skipped disk={index} {error:?}");
                last = Failure::Disk(error);
            }
            Err(other) => return Err(other),
        }
    }
    Err(last)
}

/// Quita un macromódulo o módulo del primer disco instalado. Conserva su kernel
/// y los paquetes que sigan haciendo falta.
fn try_remove(
    frames: &mut FrameAllocator,
    disks: &mut [Box<dyn Disk>],
    name: &[u8],
) -> Result<usize, Failure> {
    let (index, system) = find_installed(disks)?;
    with_partition(
        frames,
        disks[index].as_mut(),
        system,
        |frames, disk, old| {
            let efi = fat::read(old, b"BOOTX64 EFI").ok_or(Failure::NotInstalled)?;
            let mut selection = names(fat::read(old, PROFILES).ok_or(Failure::UnknownProfile)?)?;
            let before = selection.len();
            selection.retain(|p| p.as_bytes() != name.trim_ascii());
            if selection.len() == before {
                return Err(Failure::UnknownProfile);
            }
            let published = fat::read(old, CATALOG).ok_or(Failure::BadCatalog)?;
            let bundle = fat::read(old, PACKAGES).unwrap_or_default();
            let parsed = catalog(published)?;
            let (selected, needs_model) = select(&all_signed(bundle)?, &parsed, &selection)?;
            let contents = Contents {
                bundle: &selected,
                catalog: published,
                profiles: selection.join(" ").into_bytes(),
                session: parsed.session(&selection).unwrap_or_default(),
                model: if needs_model {
                    fat::read(old, MODEL).ok_or(Failure::MissingModel)?
                } else {
                    &[]
                },
                drivers: fat::read(old, DRIVERS).unwrap_or_default(),
                kernel: version_bytes(read_version(fat::read(old, KERNEL).unwrap_or_default())),
            };
            rewrite_disk(frames, disk, efi, &contents)?;
            Ok(index)
        },
    )
}

pub fn install(
    frames: &mut FrameAllocator,
    disks: &mut [Box<dyn Disk>],
    images: Images,
    bundle: Option<&[u8]>,
    catalog: Option<&[u8]>,
    drivers: Option<&[u8]>,
    selection: &[u8],
) {
    let drivers = drivers.unwrap_or_default();
    let _ = match try_install(frames, disks, images, bundle, catalog, drivers, selection) {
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
