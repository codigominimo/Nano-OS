//! Instalación en un disco vacío del volumen del que se arrancó, si lleva la
//! marca `EFI/NANO/INSTALL`. Lo instalado no la lleva.

use crate::devices::Platform;
use crate::{arch, println};
use core::fmt::Write;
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
    let files: [fat::File; 1] = [(b"REPO       ", repository)];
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

/// Escribe en el primer disco vacío; los que tengan datos no se tocan.
pub fn install(platform: &mut Platform, source: &[u8]) {
    if fat::read(source, b"INSTALL    ").is_none() {
        return;
    }
    let Some(volume) = clean(platform, source) else {
        println!("NANO install=failed volumen de arranque incompleto");
        return;
    };
    for (index, block) in platform.disks.iter().enumerate() {
        match install::install(&mut External(block), volume) {
            Ok(()) => {
                println!("NANO install=ok disk={index}");
                return;
            }
            Err(error) => println!("NANO install.skipped disk={index} {error:?}"),
        }
    }
    println!("NANO install=failed sin disco vacío");
}
