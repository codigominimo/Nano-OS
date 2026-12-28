//! Protocolo virtio-blk, una petición cada vez: lo comparten el paquete de
//! x86-64 y los kernels que lo enlazan.

use crate::disk::{SECTOR, Sectors};
use crate::irq::Handler;
use crate::virtio::{Bus, Part, SPACE, Transport};
use nano_kernel::pci;

// Distribución del búfer: cabecera, estado y datos.
const HEADER: u64 = 0;
const STATUS: u64 = 16;
const DATA: u64 = 512;
const READ: u32 = 0;
const WRITE: u32 = 1;

pub struct BlockDisk {
    transport: Transport,
    sectors: u64,
}

/// Transicional y moderno.
pub fn matches(device: pci::Device) -> bool {
    device.vendor == 0x1AF4 && matches!(device.id, 0x1001 | 0x1042)
}

impl BlockDisk {
    /// Ver [`Transport::interrupts`].
    pub fn interrupts<B: Bus>(
        &mut self,
        platform: &mut B,
        device: pci::Device,
        register: impl FnOnce(&mut B, u64, Handler) -> bool,
        sleep: extern "C" fn(),
    ) {
        self.transport.interrupts(platform, device, register, sleep);
    }

    pub fn open(platform: &mut impl Bus, device: pci::Device) -> Result<Self, &'static str> {
        let transport = Transport::open(platform, device)?;
        let sectors = transport.config_u64().ok_or("no declared capacity")?;
        Ok(Self { transport, sectors })
    }
}

impl Sectors for BlockDisk {
    const CHUNK: usize = (SPACE - DATA) as usize / SECTOR * SECTOR;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        &mut self.transport.buffer()[DATA as usize..]
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        let kind = if write { WRITE } else { READ };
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
                part(DATA, length as u32, !write),
                part(STATUS, 1, true),
            ])
            .ok()?;
        let expected = if write { 1 } else { length + 1 };
        let ok = written as usize == expected && self.transport.buffer()[STATUS as usize] == 0;
        ok.then_some(())
    }
}
