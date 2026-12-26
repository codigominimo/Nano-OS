//! Controlador virtio-blk (interfaz moderna), una petición cada vez. Se
//! distribuye por el repositorio y el kernel lo carga si ve su hardware.
#![no_std]
#![no_main]

use nano_driver::disk::{self, Kernel, SECTOR, Sectors};
use nano_driver::virtio::{Part, SPACE, Transport};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

// Distribución del búfer: cabecera, estado y datos.
const HEADER: u64 = 0;
const STATUS: u64 = 16;
const DATA: u64 = 512;
const READ: u32 = 0;
const WRITE: u32 = 1;

struct BlockDisk {
    transport: Transport,
    sectors: u64,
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

/// # Safety
/// Los punteros deben ser válidos durante la llamada, como los entrega el kernel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nano_driver_entry(host: *const Host, device: *const PciDevice) -> u32 {
    // SAFETY: garantizado por el llamador.
    let (host, device) = unsafe { (&*host, *device) };
    if host.version != VERSION {
        return FAILED;
    }
    // Transicional y moderno.
    if device.vendor != 0x1AF4 || !matches!(device.id, 0x1001 | 0x1042) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Ok(transport) = Transport::open(&mut kernel, device.pci()) else {
        return FAILED;
    };
    let Some(sectors) = transport.config_u64() else {
        return FAILED;
    };
    match disk::add(host, BlockDisk { transport, sectors }) {
        Some(()) => OK,
        None => FAILED,
    }
}
