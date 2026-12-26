//! Controlador virtio-blk (interfaz moderna), una petición cada vez. Se
//! distribuye por el repositorio y el kernel lo carga si ve su hardware.
#![no_std]
#![no_main]

use core::ffi::c_void;
use nano_driver::virtio::{Bus, Part, SPACE, Transport};
use nano_driver::{Block, FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};
use nano_kernel::pci;

#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const SECTOR: usize = 512;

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
    fn transfer(&mut self, kind: u32, sector: u64, length: usize) -> Option<()> {
        let end = sector.checked_add((length / SECTOR) as u64);
        if !length.is_multiple_of(SECTOR) || end.is_none_or(|end| end > self.sectors) {
            return None;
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
            .ok()?;
        let expected = if kind == READ { length + 1 } else { 1 };
        let ok = written as usize == expected && self.transport.buffer()[STATUS as usize] == 0;
        ok.then_some(())
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Option<()> {
        for (index, chunk) in data.chunks_mut(CHUNK).enumerate() {
            let at = sector + (index * CHUNK / SECTOR) as u64;
            self.transfer(READ, at, chunk.len())?;
            chunk.copy_from_slice(&self.transport.buffer()[DATA as usize..][..chunk.len()]);
        }
        Some(())
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Option<()> {
        for (index, chunk) in data.chunks(CHUNK).enumerate() {
            let at = sector + (index * CHUNK / SECTOR) as u64;
            self.transport.buffer()[DATA as usize..][..chunk.len()].copy_from_slice(chunk);
            self.transfer(WRITE, at, chunk.len())?;
        }
        Some(())
    }
}

extern "C" fn read(context: *mut c_void, sector: u64, data: *mut u8, length: usize) -> bool {
    // SAFETY: `context` es el disco que creó la entrada y el kernel pasa un
    // búfer propio de `length` bytes, sin llamadas simultáneas.
    let (disk, data) = unsafe {
        (
            &mut *context.cast::<BlockDisk>(),
            core::slice::from_raw_parts_mut(data, length),
        )
    };
    disk.read(sector, data).is_some()
}

extern "C" fn write(context: *mut c_void, sector: u64, data: *const u8, length: usize) -> bool {
    // SAFETY: como en `read`.
    let (disk, data) = unsafe {
        (
            &mut *context.cast::<BlockDisk>(),
            core::slice::from_raw_parts(data, length),
        )
    };
    disk.write(sector, data).is_some()
}

struct Kernel<'a>(&'a Host);

impl pci::ConfigSpace for Kernel<'_> {
    fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
        (self.0.config_read)(self.0.context, bus, device, function, offset)
    }
}

impl Bus for Kernel<'_> {
    fn config_write(&mut self, d: pci::Device, offset: u8, value: u32) {
        (self.0.config_write)(self.0.context, d.bus, d.device, d.function, offset, value);
    }

    fn map_mmio(&mut self, address: u64, length: u64) -> Result<(), &'static str> {
        (self.0.map_mmio)(self.0.context, address, length)
            .then_some(())
            .ok_or("no se pudo mapear el dispositivo")
    }

    fn page(&mut self) -> Option<u64> {
        Some((self.0.page)(self.0.context)).filter(|&page| page != 0)
    }

    fn tsc_khz(&self) -> u64 {
        self.0.tsc_khz
    }
}

/// # Safety
/// Los punteros deben ser válidos durante la llamada, como los entrega el kernel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nano_driver_entry(
    host: *const Host,
    device: *const PciDevice,
    out: *mut Block,
) -> u32 {
    // SAFETY: garantizado por el llamador.
    let (host, device, out) = unsafe { (&*host, *device, &mut *out) };
    if host.version != VERSION {
        return FAILED;
    }
    // Transicional y moderno.
    if device.vendor != 0x1AF4 || !matches!(device.id, 0x1001 | 0x1042) {
        return NOT_MINE;
    }
    let found = pci::Device {
        bus: device.bus,
        device: device.device,
        function: device.function,
        vendor: device.vendor,
        id: device.id,
        class: device.class,
        subclass: device.subclass,
        interface: device.interface,
    };
    let mut kernel = Kernel(host);
    let Ok(transport) = Transport::open(&mut kernel, found) else {
        return FAILED;
    };
    let (Some(sectors), Some(state)) = (transport.config_u64(), kernel.page()) else {
        return FAILED;
    };
    const { assert!(size_of::<BlockDisk>() <= 4096) };
    let state = state as *mut BlockDisk;
    // SAFETY: marco propio, alineado y con sitio; vive lo que el sistema.
    unsafe { state.write(BlockDisk { transport, sectors }) };
    *out = Block {
        context: state.cast(),
        sectors,
        read: Some(read),
        write: Some(write),
    };
    OK
}
