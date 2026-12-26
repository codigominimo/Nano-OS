//! Lo que comparten los controladores de disco: el acceso a lo que presta el
//! kernel y el paso de su estado a la tabla [`Block`].

use crate::virtio::Bus;
use crate::{Block, Host, PciDevice};
use core::ffi::c_void;
use nano_kernel::pci;

pub const SECTOR: usize = 512;

/// Un disco que mueve como mucho [`Sectors::CHUNK`] bytes cada vez a través de
/// un búfer propio.
pub trait Sectors: Sized {
    /// Múltiplo de [`SECTOR`].
    const CHUNK: usize;
    fn sectors(&self) -> u64;
    /// Los primeros `CHUNK` bytes reciben o aportan los datos.
    fn buffer(&mut self) -> &mut [u8];
    /// Mueve `length` bytes, ya dentro del disco, entre `sector` y el búfer.
    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()>;
}

fn inside(disk: &impl Sectors, sector: u64, length: usize) -> bool {
    let end = sector.checked_add((length / SECTOR) as u64);
    length.is_multiple_of(SECTOR) && end.is_some_and(|end| end <= disk.sectors())
}

extern "C" fn read<T: Sectors>(
    context: *mut c_void,
    sector: u64,
    data: *mut u8,
    length: usize,
) -> bool {
    // SAFETY: `context` es el disco que registró `add` y el kernel pasa un búfer
    // propio de `length` bytes, sin llamadas simultáneas.
    let (disk, data) = unsafe {
        (
            &mut *context.cast::<T>(),
            core::slice::from_raw_parts_mut(data, length),
        )
    };
    inside(disk, sector, length)
        && data.chunks_mut(T::CHUNK).enumerate().all(|(index, chunk)| {
            let at = sector + (index * T::CHUNK / SECTOR) as u64;
            let done = disk.transfer(false, at, chunk.len()).is_some();
            chunk.copy_from_slice(&disk.buffer()[..chunk.len()]);
            done
        })
}

extern "C" fn write<T: Sectors>(
    context: *mut c_void,
    sector: u64,
    data: *const u8,
    length: usize,
) -> bool {
    // SAFETY: como en `read`.
    let (disk, data) = unsafe {
        (
            &mut *context.cast::<T>(),
            core::slice::from_raw_parts(data, length),
        )
    };
    inside(disk, sector, length)
        && data.chunks(T::CHUNK).enumerate().all(|(index, chunk)| {
            let at = sector + (index * T::CHUNK / SECTOR) as u64;
            disk.buffer()[..chunk.len()].copy_from_slice(chunk);
            disk.transfer(true, at, chunk.len()).is_some()
        })
}

/// Entrega un disco al kernel; su estado queda en un marco propio.
pub fn add<T: Sectors>(host: &Host, disk: T) -> Option<()> {
    const { assert!(size_of::<T>() <= 4096 && align_of::<T>() <= 4096) };
    let sectors = disk.sectors();
    let state = Kernel(host).page()? as *mut T;
    // SAFETY: marco propio, alineado y con sitio; vive lo que el sistema.
    unsafe { state.write(disk) };
    let block = Block {
        context: state.cast(),
        sectors,
        read: Some(read::<T>),
        write: Some(write::<T>),
    };
    (host.disk)(host.context, &block);
    Some(())
}

impl PciDevice {
    pub fn pci(self) -> pci::Device {
        pci::Device {
            bus: self.bus,
            device: self.device,
            function: self.function,
            vendor: self.vendor,
            id: self.id,
            class: self.class,
            subclass: self.subclass,
            interface: self.interface,
        }
    }
}

/// El kernel visto como [`Bus`].
pub struct Kernel<'a>(pub &'a Host);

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

/// Activa memoria y DMA y devuelve la dirección de la BAR de memoria `index`.
pub fn memory_bar(kernel: &mut Kernel, device: pci::Device, index: u8) -> Option<u64> {
    use pci::ConfigSpace;
    let offset = 0x10 + index * 4;
    let mut read = |at| kernel.read(device.bus, device.device, device.function, at);
    let low = read(offset);
    let command = read(4) & 0xFFFF;
    if low & 1 != 0 {
        return None;
    }
    let high = if low & 0b110 == 0b100 {
        read(offset + 4)
    } else {
        0
    };
    // Escribir ceros en los bits de estado no los borra.
    kernel.config_write(device, 4, command | 0b110);
    Some((u64::from(high) << 32) | u64::from(low & !0xF)).filter(|&address| address != 0)
}
