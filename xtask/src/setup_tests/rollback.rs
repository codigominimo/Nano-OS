//! Vuelta atrás: un sistema a prueba que no se confirma no se queda.

use crate::install_tests::{disk_args, read};
use crate::{QEMU_SUCCESS, TIMEOUT, compile, expect, qemu};
use nano_kernel::fat;
use nano_kernel::install::{self, Disk, DiskError, SECTOR};
use std::fs;
use std::path::Path;

struct Image(Vec<u8>);

impl Disk for Image {
    fn sectors(&self) -> u64 {
        (self.0.len() / SECTOR) as u64
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        let at = sector as usize * SECTOR;
        data.copy_from_slice(self.0.get(at..at + data.len()).ok_or(DiskError)?);
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        let at = sector as usize * SECTOR;
        let target = self.0.get_mut(at..at + data.len()).ok_or(DiskError)?;
        target.copy_from_slice(data);
        Ok(())
    }
}

/// El sistema fijo del disco, con `efi` como kernel si se da uno.
fn copy(image: &mut Image, efi: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let (first, sectors) = install::installed(image).map_err(|e| format!("{e:?}"))?;
    let mut old = vec![0; sectors as usize * SECTOR];
    image.read(first, &mut old).map_err(|e| format!("{e:?}"))?;
    let kernel = fat::read(&old, b"BOOTX64 EFI").ok_or("sin kernel")?;
    let efi = efi.unwrap_or(kernel);
    let names = [
        b"PACKAGES   ",
        b"CATALOG    ",
        b"DRIVERS    ",
        b"PROFILES   ",
        b"MODEL      ",
        b"KERNEL     ",
    ];
    let files: Vec<fat::File> = names
        .into_iter()
        .filter_map(|name| Some((name, fat::read(&old, name)?)))
        .collect();
    let mut volume = vec![0; fat::volume_bytes(efi, &files).ok_or("no cabe")?];
    fat::write_volume(&mut volume, efi, &files).ok_or("no cabe")?;
    Ok(volume)
}

fn boot(disk: &Path) -> Result<qemu::Run, String> {
    let args = disk_args(disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    qemu::headless(None, &extra, TIMEOUT)
}

/// Un sistema que arranca bien se queda en la consola.
fn leave(disk: &Path) -> Result<qemu::Run, String> {
    let args = disk_args(disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    qemu::answer(&extra, &[(super::PROMPT, "exit")], TIMEOUT)
}

fn stage(disk: &Path, efi: Option<&[u8]>) -> Result<(), String> {
    let mut image = Image(read(disk)?);
    let volume = copy(&mut image, efi)?;
    if install::stage(&mut image, &volume) != Ok(true) {
        return Err("el disco no admite pruebas".into());
    }
    fs::write(disk, image.0).map_err(|e| e.to_string())
}

fn kept(disk: &Path, system: (u64, u64)) -> Result<(), String> {
    let mut image = Image(read(disk)?);
    if install::installed(&mut image) != Ok(system) || install::confirm(&mut image) != Ok(false) {
        return Err("el sistema fijo cambió".into());
    }
    Ok(())
}

pub fn run(disk: &Path) -> Result<(), String> {
    let system = install::installed(&mut Image(read(disk)?)).map_err(|e| format!("{e:?}"))?;

    let broken = compile(
        "nano-boot",
        &["--features", "selftest-early-panic"],
        "nano-boot",
    )?;
    stage(disk, Some(&broken))?;
    // El pánico reinicia, y `-no-reboot` cierra QEMU.
    let run = boot(disk)?;
    expect(&run, 0, &["NANO loader.trial", "NANO PANIC"])?;
    let run = leave(disk)?;
    expect(&run, QEMU_SUCCESS, &["NANO READY"])?;
    if run.serial.contains("NANO PANIC") {
        return Err("se volvió a probar un sistema que falló".into());
    }
    kept(disk, system)?;
    println!("ok setup::returns-after-a-panic");

    // Un cuelgue: el cargador ya apuntó la prueba y se apaga sin confirmar.
    stage(disk, None)?;
    let mut image = Image(read(disk)?);
    let at = (2048 + nano_kernel::boot_state::SECTOR_IN_ESP) as usize * SECTOR;
    let mut sector = [0; SECTOR];
    sector.copy_from_slice(&image.0[at..at + SECTOR]);
    let state = nano_kernel::boot_state::State::decode(&sector).ok_or("sin STATE")?;
    let tried = nano_kernel::boot_state::choose(state)
        .1
        .ok_or("sin prueba")?;
    image.0[at..at + SECTOR].copy_from_slice(&tried.encode());
    fs::write(disk, image.0).map_err(|e| e.to_string())?;
    let run = leave(disk)?;
    expect(&run, QEMU_SUCCESS, &["NANO READY"])?;
    if run.serial.contains("NANO loader.trial") {
        return Err("se repitió la prueba".into());
    }
    kept(disk, system)?;
    println!("ok setup::returns-after-a-hang");
    Ok(())
}
