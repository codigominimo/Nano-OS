//! Controlador virtio-blk (interfaz moderna), una petición cada vez.

use super::Platform;
use super::virtio_pci::{Part, SPACE, Transport};
use alloc::boxed::Box;
use nano_kernel::install::{Disk, DiskError, SECTOR};
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

const BLOCK: Capability = Capability {
    name: "block",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-blk",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[BLOCK],
    requires: &[super::virtio_pci::TRANSPORT],
    depends: &[],
    conflicts: &[],
    // Transicional y moderno.
    hardware: &[(0x1AF4, 0x1001), (0x1AF4, 0x1042)],
    ram_kib: 32,
};

// Distribución del búfer: cabecera, estado y datos.
const HEADER: u64 = 0;
const STATUS: u64 = 16;
const DATA: u64 = 512;
const CHUNK: usize = (SPACE - DATA) as usize / SECTOR * SECTOR;
const READ: u32 = 0;
const WRITE: u32 = 1;

struct BlockDisk {
    transport: Transport,
    sectors: u64,
}

impl BlockDisk {
    fn transfer(&mut self, kind: u32, sector: u64, length: usize) -> Result<(), DiskError> {
        let end = sector.checked_add((length / SECTOR) as u64);
        if !length.is_multiple_of(SECTOR) || end.is_none_or(|end| end > self.sectors) {
            return Err(DiskError);
        }
        let buffer = self.transport.buffer();
        buffer[..16].fill(0);
        buffer[..4].copy_from_slice(&kind.to_le_bytes());
        buffer[8..16].copy_from_slice(&sector.to_le_bytes());
        buffer[STATUS as usize] = 0xFF;
        let part = |offset, length, device_writes| Part {
            offset,
            length,
            device_writes,
        };
        let written = self
            .transport
            .request(&[
                part(HEADER, 16, false),
                part(DATA, length as u32, kind == READ),
                part(STATUS, 1, true),
            ])
            .map_err(|_| DiskError)?;
        let expected = if kind == READ { length + 1 } else { 1 };
        let ok = written as usize == expected && self.transport.buffer()[STATUS as usize] == 0;
        ok.then_some(()).ok_or(DiskError)
    }
}

impl Disk for BlockDisk {
    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        for (index, chunk) in data.chunks_mut(CHUNK).enumerate() {
            let at = sector + (index * CHUNK / SECTOR) as u64;
            self.transfer(READ, at, chunk.len())?;
            chunk.copy_from_slice(&self.transport.buffer()[DATA as usize..][..chunk.len()]);
        }
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        for (index, chunk) in data.chunks(CHUNK).enumerate() {
            let at = sector + (index * CHUNK / SECTOR) as u64;
            self.transport.buffer()[DATA as usize..][..chunk.len()].copy_from_slice(chunk);
            self.transfer(WRITE, at, chunk.len())?;
        }
        Ok(())
    }
}

struct Driver;

pub fn load<'a>() -> Box<dyn Module<Platform<'a>>> {
    Box::new(Driver)
}

impl<'a> Module<Platform<'a>> for Driver {
    fn start(
        &mut self,
        platform: &mut Platform<'a>,
        devices: &[pci::Device],
    ) -> Result<(), &'static str> {
        for &device in devices {
            let transport = Transport::open(platform, device)?;
            let sectors = transport.config_u64().ok_or("sin capacidad declarada")?;
            platform
                .disks
                .push(Box::new(BlockDisk { transport, sectors }));
        }
        Ok(())
    }
}
