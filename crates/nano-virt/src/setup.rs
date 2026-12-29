//! Instalador por el puerto serie, si el volumen del que se arrancó lleva la
//! marca `EFI/NANO/INSTALL`: se elige un disco vacío y se confirma. Lo
//! instalado no lleva la marca.

use crate::devices::Platform;
use crate::{Serial, arch, println, screen};
use alloc::vec::Vec;
use core::fmt::Write;
use nano_abi::tr;
use nano_driver::Block;
use nano_kernel::catalog::Catalog;
use nano_kernel::fat;
use nano_kernel::install::{self, Disk, DiskError, Format, InstallError};
use nano_kernel::module::Kind;
use nano_kernel::package;
use nano_kernel::paging39::PAGE;

struct External<'a>(&'a Block);

impl Disk for External<'_> {
    fn sectors(&self) -> u64 {
        self.0.sectors
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        let read = self.0.read.ok_or(DiskError)?;
        read(self.0.context, sector, data.as_mut_ptr(), data.len())
            .then_some(())
            .ok_or(DiskError)
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        let write = self.0.write.ok_or(DiskError)?;
        write(self.0.context, sector, data.as_ptr(), data.len())
            .then_some(())
            .ok_or(DiskError)
    }
}

/// Un disco que se queda la consola.
pub struct Owned(pub Block);

impl Disk for Owned {
    fn sectors(&self) -> u64 {
        External(&self.0).sectors()
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        External(&self.0).read(sector, data)
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        External(&self.0).write(sector, data)
    }
}

/// El volumen que se instala: el ejecutable y el repositorio.
fn clean(
    platform: &mut Platform,
    source: &[u8],
    profiles: &str,
    session: &str,
    // Catálogo y paquetes que quedan en el disco, si el medio los trae.
    (catalog, packages): (Option<&[u8]>, &[u8]),
) -> Option<&'static [u8]> {
    let (short, long) = arch::BOOT_FILE;
    let efi = fat::read(source, short)?;
    let repository = fat::read(source, b"REPO       ")?;
    let mut files: Vec<fat::File> = alloc::vec![
        (b"REPO       ", repository),
        (b"PROFILES   ", profiles.as_bytes()),
        (b"SESSION    ", session.as_bytes()),
    ];
    if let Some(catalog) = catalog {
        files.push((b"CATALOG    ", catalog));
    }
    if !packages.is_empty() {
        files.push((b"PACKAGES   ", packages));
    }
    let size = fat::volume_bytes(efi, &files)?;
    let at = platform
        .frames
        .alloc_contiguous(size.div_ceil(PAGE as usize))?;
    // SAFETY: marcos contiguos recién reservados y mapeados en identidad.
    let volume = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size) };
    volume.fill(0);
    fat::write_volume_as(volume, short, long, efi, &files)?;
    Some(volume)
}

/// Una línea del puerto serie o del teclado, con eco y borrado; los signos que no sean ASCII
/// imprimible se ignoran. Espera lo que haga falta.
fn line(buffer: &mut [u8; 32]) -> &str {
    let mut length = 0;
    loop {
        let Some(byte) = screen::key() else {
            core::hint::spin_loop();
            continue;
        };
        match byte {
            b'\r' | b'\n' if length > 0 => break,
            b'\r' => break,
            // El salto que sigue a un retorno no es otra respuesta.
            8 | 127 if length > 0 => {
                length -= 1;
                let _ = Serial.write_str("\x08 \x08");
            }
            b' '..=b'~' if length < buffer.len() => {
                buffer[length] = byte;
                length += 1;
                let _ = Serial.write_char(char::from(byte));
            }
            _ => {}
        }
    }
    let _ = Serial.write_char('\n');
    core::str::from_utf8(&buffer[..length]).unwrap_or_default()
}

fn ask<'a>(question: core::fmt::Arguments, buffer: &'a mut [u8; 32]) -> &'a str {
    // Lo tecleado antes de preguntar no cuenta.
    while screen::key().is_some() {}
    let _ = write!(Serial, "{question} ");
    line(buffer).trim()
}

/// ¿Tiene esta máquina todo lo que piden esos perfiles?
fn available(catalog: &Catalog, selection: &[&str]) -> bool {
    let abi = (nano_abi::VERSION as u16, nano_driver::VERSION as u16);
    catalog
        .plan(selection, &[], arch::MODULE_ARCH, abi.0, abi.1)
        .is_ok()
}

/// Sin red, todo programa elegido ha de estar entre `packages`.
fn carried(catalog: &Catalog, selection: &[&str], packages: &[u8]) -> bool {
    let abi = (nano_abi::VERSION as u16, nano_driver::VERSION as u16);
    let plan = catalog.plan(selection, &[], arch::MODULE_ARCH, abi.0, abi.1);
    plan.is_ok_and(|plan| {
        plan.iter()
            .filter(|i| !i.builtin && i.manifest.kind != Kind::Driver)
            .all(|i| package::find(packages, i.manifest.name, arch::PROGRAM_PACKAGE).is_some())
    })
}

/// Añade o quita perfiles en el primer disco instalado. Conserva su kernel y
/// su repositorio.
fn change_profiles(
    platform: &mut Platform,
    source: &[u8],
    catalog: &Catalog,
    (add, names): (bool, &[&str]),
    online: bool,
) {
    let mut disks = core::mem::take(&mut platform.disks);
    let found = disks.iter().enumerate().find_map(|(index, block)| {
        let (first, sectors) = install::installed(&mut External(block)).ok()?;
        Some((index, first, usize::try_from(sectors).ok()?))
    });
    let Some((index, first, sectors)) = found else {
        println!("NANO change=failed not installed");
        return;
    };
    let mut disk = External(&disks[index]);
    let bytes = sectors * install::SECTOR;
    let Some(at) = platform
        .frames
        .alloc_contiguous(bytes.div_ceil(PAGE as usize))
    else {
        println!("NANO change=failed out of memory");
        return;
    };
    // SAFETY: marcos contiguos recién reservados y mapeados en identidad.
    let old = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, bytes) };
    if disk.read(first, old).is_err() {
        println!("NANO change=failed cannot read the disk");
        return;
    }
    let installed = fat::read(old, b"PROFILES   ")
        .and_then(|text| core::str::from_utf8(text).ok())
        .unwrap_or_default();
    let Some(after) = nano_kernel::catalog::change(installed, add, names) else {
        println!("NANO change=unchanged disk={index}");
        return;
    };
    if !available(catalog, &after) {
        println!("NANO change=failed profile not available on this machine");
        return;
    }
    let session = catalog.session(&after).unwrap_or("console");
    // Lo del medio y, además, lo que el disco ya tenía.
    let medium = fat::read(source, b"PACKAGES   ").unwrap_or_default();
    let had = fat::read(old, b"PACKAGES   ").unwrap_or_default();
    let room = medium.len() + had.len();
    let Some(at) = platform
        .frames
        .alloc_contiguous(room.max(1).div_ceil(PAGE as usize))
    else {
        println!("NANO change=failed out of memory");
        return;
    };
    // SAFETY: marcos contiguos recién reservados y mapeados en identidad.
    let merged = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, room) };
    let length = package::merge(medium, had, merged).unwrap_or_default();
    let packages = &merged[..length];
    if !online && !carried(catalog, &after, packages) {
        println!("NANO change=failed profile not on this medium");
        return;
    }
    let kept = fat::read(source, b"CATALOG    ").or_else(|| fat::read(old, b"CATALOG    "));
    let Some(volume) = clean(platform, old, &after.join(" "), session, (kept, packages)) else {
        println!("NANO change=failed incomplete installed volume");
        return;
    };
    let mut buffer = [0; 32];
    let confirm = tr!("Type YES to continue:", "Escribe SI para continuar:");
    let shown = after.join(" ");
    if !ask(format_args!("{shown}. {confirm}"), &mut buffer).eq_ignore_ascii_case(tr!("yes", "si"))
    {
        println!(
            "{}",
            tr!("Nothing has been written.", "No se ha escrito nada.")
        );
        return;
    }
    match install::rewrite(&mut External(&disks[index]), volume) {
        Ok(()) => println!("NANO change=ok disk={index}"),
        Err(error) => println!("NANO change=failed {error:?}"),
    }
    platform.disks = core::mem::take(&mut disks);
}

/// El formato de la partición de datos; Enter, exFAT.
fn data_format() -> Format {
    let mut buffer = [0; 32];
    loop {
        let question = tr!(
            "Data partition format: 1 exFAT (default), 2 FAT32, 3 NTFS, 4 ext4:",
            "Formato de la partición de datos: 1 exFAT (por defecto), 2 FAT32, 3 NTFS, 4 ext4:"
        );
        match ask(format_args!("{question}"), &mut buffer) {
            "" | "1" => return Format::Exfat,
            "2" => return Format::Fat32,
            "3" => return Format::Ntfs,
            "4" => return Format::Ext4,
            _ => {}
        }
    }
}
/// Enseña los discos, pregunta y escribe. Sin un «SI» no se toca nada.
pub fn install(platform: &mut Platform, source: &[u8], catalog: &Catalog, online: bool) {
    if fat::read(source, b"INSTALL    ").is_none() {
        return;
    }
    // Qué perfiles: solo valen los que tienen todo para esta máquina.
    let mut names = [0; 32];
    let question = tr!(
        "What to install (names separated by spaces):",
        "Qué instalar (nombres separados por espacios):"
    );
    let chosen = ask(format_args!("{question}"), &mut names);
    let (first, rest) = chosen.split_once(' ').unwrap_or((chosen, ""));
    if first == tr!("add", "anadir") || first == tr!("remove", "quitar") {
        let names: Vec<&str> = rest.split_whitespace().collect();
        let change = (first == tr!("add", "anadir"), &names[..]);
        change_profiles(platform, source, catalog, change, online);
        return;
    }
    let chosen = if chosen.is_empty() { "core" } else { chosen };
    let selection: Vec<&str> = chosen.split_whitespace().collect();
    if !available(catalog, &selection) {
        println!("NANO install=failed profile not available on this machine");
        return;
    }
    let packages = fat::read(source, b"PACKAGES   ").unwrap_or_default();
    if !online && !carried(catalog, &selection, packages) {
        println!("NANO install=failed profile not on this medium");
        return;
    }
    let session = catalog.session(&selection).unwrap_or("console");
    let kept = (fat::read(source, b"CATALOG    "), packages);
    let Some(volume) = clean(platform, source, chosen, session, kept) else {
        println!("NANO install=failed incomplete boot volume");
        return;
    };
    let mut usable = false;
    for (index, block) in platform.disks.iter().enumerate() {
        let mib = block.sectors / 2048;
        match install::check(&mut External(block), volume.len()) {
            Ok(()) => {
                println!(
                    "  {} {index}: {mib} MiB, {}",
                    tr!("disk", "disco"),
                    tr!("empty", "vacío")
                );
                usable = true;
            }
            Err(error) => {
                println!("NANO install.skipped disk={index} {error:?}");
                // Con datos también vale, si se pide borrarlo.
                usable |= error == InstallError::NotEmpty;
            }
        }
    }
    if !usable {
        println!("NANO install=failed no empty disk");
        return;
    }
    let mut buffer = [0; 32];
    let chosen = ask(
        format_args!(
            "{}",
            tr!("Target disk (number):", "Disco de destino (número):")
        ),
        &mut buffer,
    )
    .parse::<usize>()
    .ok();
    let Some((index, block)) = chosen.and_then(|i| Some((i, platform.disks.get(i)?))) else {
        println!(
            "{}",
            tr!("Nothing has been written.", "No se ha escrito nada.")
        );
        return;
    };
    let erase = match install::check(&mut External(block), volume.len()) {
        Ok(()) => false,
        Err(InstallError::NotEmpty) => true,
        Err(error) => {
            println!(
                "{} ({error:?}). {}",
                tr!("That disk cannot be used", "Ese disco no sirve"),
                tr!("Nothing has been written.", "No se ha escrito nada.")
            );
            return;
        }
    };
    let format = match block.sectors >= install::ASK_FORMAT {
        true => data_format(),
        false => Format::default(),
    };
    let answer = if erase {
        let what = tr!("Disk", "El disco");
        let how = tr!(
            "has data and ALL of it will be lost. Type ERASE to continue:",
            "tiene datos y se perderán TODOS. Escribe BORRAR para continuar:"
        );
        ask(format_args!("{what} {index} {how}"), &mut buffer)
            .eq_ignore_ascii_case(tr!("erase", "borrar"))
    } else {
        let writing = tr!("Writing to disk", "Se escribirá en el disco");
        let how = tr!("Type YES to continue:", "Escribe SI para continuar:");
        ask(format_args!("{writing} {index}. {how}"), &mut buffer)
            .eq_ignore_ascii_case(tr!("yes", "si"))
    };
    if !answer {
        println!(
            "{}",
            tr!("Nothing has been written.", "No se ha escrito nada.")
        );
        return;
    }
    if erase && let Err(error) = install::wipe(&mut External(block)) {
        println!("NANO install=failed {error:?}");
        return;
    }
    match install::install(&mut External(block), volume, format) {
        Ok(()) => println!("NANO install=ok disk={index}"),
        Err(error) => println!("NANO install=failed {error:?}"),
    }
}
