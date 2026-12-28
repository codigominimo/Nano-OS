//! Discos y memorias USB (transporte de solo datos masivos con órdenes SCSI).
//! Las transferencias las hace el controlador xHCI del kernel.
#![no_std]
#![no_main]

use nano_driver::disk::{self, Kernel, SECTOR, Sectors};
use nano_driver::virtio::{Bus, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, USB_BUS, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const TEST_UNIT_READY: u8 = 0x00;
const REQUEST_SENSE: u8 = 0x03;
const READ_CAPACITY: u8 = 0x25;
const READ: u8 = 0x28;
const WRITE: u8 = 0x2A;
const SYNCHRONIZE: u8 = 0x35;

struct Drive {
    handle: u8,
    bulk: extern "C" fn(u8, bool, u64, u32) -> bool,
    /// Marco para la orden y el estado.
    control: u64,
    data: u64,
    sectors: u64,
    tag: u32,
}

impl Drive {
    fn transport(&self, input: bool, address: u64, length: usize) -> Option<()> {
        (self.bulk)(self.handle, input, address, length as u32).then_some(())
    }

    /// Una orden SCSI con `length` bytes de datos en el marco de datos.
    /// `Some(false)` si el disco la rechaza.
    fn command(&mut self, command: &[u8], input: bool, length: usize) -> Option<bool> {
        self.tag = self.tag.wrapping_add(1);
        let mut wrapper = [0u8; 31];
        wrapper[..4].copy_from_slice(b"USBC");
        wrapper[4..8].copy_from_slice(&self.tag.to_le_bytes());
        wrapper[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        wrapper[12] = u8::from(input) << 7;
        wrapper[14] = command.len() as u8;
        wrapper[15..15 + command.len()].copy_from_slice(command);
        // SAFETY: marco propio; el dispositivo no lo usa entre órdenes.
        unsafe { (self.control as *mut [u8; 31]).write_volatile(wrapper) };
        self.transport(false, self.control, 31)?;
        if length != 0 {
            self.transport(input, self.data, length)?;
        }
        let status = self.control + 64;
        self.transport(true, status, 13)?;
        // SAFETY: el estado acaba de llegar al marco propio.
        let status = unsafe { (status as *const [u8; 13]).read_volatile() };
        let ours = status[..4] == *b"USBS" && status[4..8] == self.tag.to_le_bytes();
        ours.then_some(status[12] == 0)
    }

    fn start(&mut self, tsc_khz: u64) -> Option<()> {
        // Tras conectarse suele rechazar las primeras órdenes.
        let mut ready = false;
        for _ in 0..50 {
            ready = self.command(&[TEST_UNIT_READY, 0, 0, 0, 0, 0], false, 0)?;
            if ready {
                break;
            }
            self.command(&[REQUEST_SENSE, 0, 0, 0, 18, 0], true, 18)?;
            let _ = wait_ms(tsc_khz, 100, || false);
        }
        let capacity = [READ_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if !ready || !self.command(&capacity, true, 8)? {
            return None;
        }
        // SAFETY: la respuesta está en el marco de datos.
        let answer = unsafe { (self.data as *const [u8; 8]).read_volatile() };
        let [a, b, c, d, e, f, g, h] = answer;
        let last = u32::from_be_bytes([a, b, c, d]);
        // Solo sectores de 512 bytes y hasta 2 TiB.
        if u32::from_be_bytes([e, f, g, h]) != SECTOR as u32 || last == u32::MAX {
            return None;
        }
        self.sectors = u64::from(last) + 1;
        Some(())
    }
}

impl Sectors for Drive {
    const CHUNK: usize = 4096;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio; solo se usa dentro de una orden.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, Self::CHUNK) }
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        let [a, b, c, d] = u32::try_from(sector).ok()?.to_be_bytes();
        let [e, f] = ((length / SECTOR) as u16).to_be_bytes();
        let code = if write { WRITE } else { READ };
        let command = [code, 0, a, b, c, d, 0, e, f, 0];
        if !self.command(&command, !write, length)? {
            return None;
        }
        if write {
            // No todas las memorias admiten vaciar la caché: se intenta.
            self.command(&[SYNCHRONIZE, 0, 0, 0, 0, 0, 0, 0, 0, 0], false, 0)?;
        }
        Some(())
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
    let found = (device.bus, device.class, device.subclass, device.interface);
    if found != (USB_BUS, 0x08, 0x06, 0x50) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let (Some(control), Some(data)) = (kernel.page(), kernel.page()) else {
        return FAILED;
    };
    let mut drive = Drive {
        handle: device.device,
        bulk: host.usb_bulk,
        control,
        data,
        sectors: 0,
        tag: 0,
    };
    // Un lector sin tarjeta no es un fallo.
    if drive.start(host.tsc_khz).is_some() && disk::add(host, drive).is_none() {
        return FAILED;
    }
    OK
}
