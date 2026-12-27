//! Instalador por el puerto serie, si el volumen del que se arrancó lleva la
//! marca `EFI/NANO/INSTALL`: se elige un disco vacío y se confirma. Lo
//! instalado no lleva la marca.

use crate::devices::Platform;
use crate::{Serial, arch, println};
use core::fmt::Write;
use nano_abi::tr;
use nano_driver::Block;
use nano_kernel::fat;
use nano_kernel::install::{self, Disk, DiskError};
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

/// El volumen que se instala: el ejecutable y el repositorio.
fn clean(platform: &mut Platform, source: &[u8]) -> Option<&'static [u8]> {
    let (short, long) = arch::BOOT_FILE;
    let efi = fat::read(source, short)?;
    let repository = fat::read(source, b"REPO       ")?;
    let files: [fat::File; 2] = [(b"REPO       ", repository), (b"SESSION    ", b"console")];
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

/// Una línea del puerto serie, con eco y borrado; los signos que no sean ASCII
/// imprimible se ignoran. Espera lo que haga falta.
fn line(buffer: &mut [u8; 16]) -> &str {
    let mut length = 0;
    loop {
        let Some(byte) = arch::get() else {
            core::hint::spin_loop();
            continue;
        };
        match byte {
            b'\r' => break,
            // El salto que sigue a un retorno no es otra respuesta.
            b'\n' if length > 0 => break,
            8 | 127 if length > 0 => {
                length -= 1;
                [8, b' ', 8].into_iter().for_each(arch::put);
            }
            b' '..=b'~' if length < buffer.len() => {
                buffer[length] = byte;
                length += 1;
                arch::put(byte);
            }
            _ => {}
        }
    }
    arch::put(b'\n');
    core::str::from_utf8(&buffer[..length]).unwrap_or_default()
}

fn ask<'a>(question: core::fmt::Arguments, buffer: &'a mut [u8; 16]) -> &'a str {
    // Lo tecleado antes de preguntar no cuenta.
    while arch::get().is_some() {}
    let _ = write!(Serial, "{question} ");
    line(buffer).trim()
}

/// Enseña los discos, pregunta y escribe. Sin un «SI» no se toca nada.
pub fn install(platform: &mut Platform, source: &[u8]) {
    if fat::read(source, b"INSTALL    ").is_none() {
        return;
    }
    let Some(volume) = clean(platform, source) else {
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
            Err(error) => println!("NANO install.skipped disk={index} {error:?}"),
        }
    }
    if !usable {
        println!("NANO install=failed no empty disk");
        return;
    }
    let mut buffer = [0; 16];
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
    if let Err(error) = install::check(&mut External(block), volume.len()) {
        println!(
            "{} ({error:?}). {}",
            tr!("That disk cannot be used", "Ese disco no sirve"),
            tr!("Nothing has been written.", "No se ha escrito nada.")
        );
        return;
    }
    let writing = tr!("Writing to disk", "Se escribirá en el disco");
    let how = tr!("Type YES to continue:", "Escribe SI para continuar:");
    let answer = ask(format_args!("{writing} {index}. {how}"), &mut buffer);
    if !answer.eq_ignore_ascii_case(tr!("yes", "si")) {
        println!(
            "{}",
            tr!("Nothing has been written.", "No se ha escrito nada.")
        );
        return;
    }
    match install::install(&mut External(block), volume) {
        Ok(()) => println!("NANO install=ok disk={index}"),
        Err(error) => println!("NANO install=failed {error:?}"),
    }
}
