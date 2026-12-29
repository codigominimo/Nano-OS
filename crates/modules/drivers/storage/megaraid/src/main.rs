//! Controladoras LSI MegaRAID SAS (interfaz MFI, 1078 y 2108): sus discos
//! lógicos, una orden cada vez y sin cola de respuestas.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_driver::disk::{Kernel, memory_bar};
use nano_driver::scsi::{self, Adapter};
use nano_driver::sleep::{self, Registers, Sleeper};
use nano_driver::virtio::{Bus, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, PciDevice, VERSION};
use nano_kernel::pci;

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const TIMEOUT_MS: u64 = 10_000;

fn read(address: u64) -> u32 {
    // SAFETY: registro o marco propios, mapeados.
    unsafe { read_volatile(address as *const u32) }
}

fn write(address: u64, value: u32) {
    // SAFETY: como en `read`.
    unsafe { write_volatile(address as *mut u32, value) }
}

/// Marco propio visto como bytes.
///
/// # Safety
/// `page` debe ser un marco propio que el dispositivo no esté usando.
unsafe fn bytes<'a>(page: u64) -> &'a mut [u8] {
    // SAFETY: garantizado por el llamador.
    unsafe { core::slice::from_raw_parts_mut(page as *mut u8, 4096) }
}

const INBOUND_DOORBELL: u64 = 0x20;
const OUTBOUND_STATUS: u64 = 0x30;
const OUTBOUND_MASK: u64 = 0x34;
const OUTBOUND_DOORBELL_CLEAR: u64 = 0xA0;
/// Los bits de aviso de las dos generaciones.
const REPLY_PENDING: u32 = 0x8000_0001;
const INBOUND_QUEUE: u64 = 0x40;
const FIRMWARE_STATE: u64 = 0xB0;
const STATE_MASK: u32 = 0xF000_0000;
const READY: u32 = 0xB000_0000;
const OPERATIONAL: u32 = 0xC000_0000;

const INIT: u8 = 0x00;
const LD_SCSI_IO: u8 = 0x03;
const DONT_POST: u16 = 0x01;
const SGL64: u16 = 0x02;
const DIR_WRITE: u16 = 0x08;
const DIR_READ: u16 = 0x10;

// En un marco: orden, sense y la descripción de la cola de respuestas que
// exige `INIT`. La cola va en otro.
const SENSE: u64 = 1024;
const QUEUE_INFO: u64 = 2048;
const PRODUCER: u64 = 3072;
const CONSUMER: u64 = 3076;

struct MegaRaid {
    sleep: Option<Sleeper>,
    base: u64,
    frame: u64,
    tsc_khz: u64,
}

impl MegaRaid {
    /// Entrega la orden ya escrita en el marco y espera su estado.
    fn fire(&mut self) -> Option<()> {
        if self.sleep.is_some() {
            write(self.base + OUTBOUND_DOORBELL_CLEAR, u32::MAX);
        }
        sleep::arm(self.sleep);
        fence(Ordering::SeqCst);
        write(self.base + INBOUND_QUEUE, self.frame as u32 | 1);
        let status = self.frame + 2;
        // SAFETY: byte de estado del marco propio.
        let state = || unsafe { read_volatile(status as *const u8) };
        sleep::until(self.sleep, self.tsc_khz, TIMEOUT_MS, || state() != 0xFF)?;
        fence(Ordering::SeqCst);
        // La cola de respuestas no se lee: se da por vaciada.
        // SAFETY: los dos índices están en el marco propio.
        unsafe {
            let produced = read_volatile((self.frame + PRODUCER) as *const u32);
            write_volatile((self.frame + CONSUMER) as *mut u32, produced);
        }
        (state() == 0).then_some(())
    }
}

impl Adapter for MegaRaid {
    fn execute(
        &mut self,
        target: u8,
        cdb: &[u8],
        data: u64,
        length: u32,
        write: bool,
    ) -> Option<()> {
        // SAFETY: no hay ninguna orden en vuelo.
        let frame = unsafe { bytes(self.frame) };
        frame[..128].fill(0);
        frame[0] = LD_SCSI_IO;
        frame[1] = 96;
        frame[2] = 0xFF;
        frame[4] = target;
        frame[6] = cdb.len() as u8;
        let direction = if write { DIR_WRITE } else { DIR_READ };
        // Solo lo que se anuncia en la cola de respuestas interrumpe.
        let post = if self.sleep.is_some() { 0 } else { DONT_POST };
        let mut flags = post | SGL64;
        if length != 0 {
            flags |= direction;
            frame[7] = 1;
            frame[48..56].copy_from_slice(&data.to_le_bytes());
            frame[56..60].copy_from_slice(&length.to_le_bytes());
        }
        frame[16..18].copy_from_slice(&flags.to_le_bytes());
        frame[20..24].copy_from_slice(&length.to_le_bytes());
        frame[24..32].copy_from_slice(&(self.frame + SENSE).to_le_bytes());
        frame[32..32 + cdb.len()].copy_from_slice(cdb);
        self.fire()
    }
}

fn open(host: &Host, device: PciDevice) -> Option<MegaRaid> {
    let kernel = &mut Kernel(host);
    // El 2108 tiene puertos en la BAR 0 y registros en la 1.
    let pci = device.pci();
    let base = memory_bar(kernel, pci, 0).or_else(|| memory_bar(kernel, pci, 1))?;
    kernel.map_mmio(base, 0x1000).ok()?;
    let tsc_khz = kernel.tsc_khz();
    let state = || read(base + FIRMWARE_STATE) & STATE_MASK;
    if state() == OPERATIONAL {
        // La usó el firmware: que vuelva a `READY`.
        write(base + INBOUND_DOORBELL, 0x02);
    }
    wait_ms(tsc_khz, 60_000, || state() == READY).ok()?;
    let frame = kernel.page()?;
    // El registro de órdenes solo admite direcciones de 32 bits.
    if frame >> 32 != 0 {
        return None;
    }
    // La tarjeta da la vuelta a la cola tras tantos huecos como órdenes admite,
    // y no acepta que se declaren más. Si no caben en un marco, no se anota.
    let entries = read(base + FIRMWARE_STATE) & 0xFFFF;
    let fits = entries <= 1024;
    let replies = kernel.page()?;
    let mut adapter = MegaRaid {
        sleep: None,
        base,
        frame,
        tsc_khz,
    };
    // SAFETY: marco recién reservado.
    let page = unsafe { bytes(frame) };
    page.fill(0);
    let info = QUEUE_INFO as usize;
    page[info + 4..info + 8].copy_from_slice(&entries.min(1024).to_le_bytes());
    page[info + 8..info + 16].copy_from_slice(&replies.to_le_bytes());
    page[info + 16..info + 24].copy_from_slice(&(frame + PRODUCER).to_le_bytes());
    page[info + 24..info + 32].copy_from_slice(&(frame + CONSUMER).to_le_bytes());
    page[0] = INIT;
    page[2] = 0xFF;
    page[16..18].copy_from_slice(&DONT_POST.to_le_bytes());
    page[20..24].copy_from_slice(&32_u32.to_le_bytes());
    page[24..32].copy_from_slice(&(frame + QUEUE_INFO).to_le_bytes());
    adapter.fire()?;
    let registers = Registers {
        status: base + OUTBOUND_STATUS,
        pending: REPLY_PENDING,
        enable: base + OUTBOUND_MASK,
        on: !REPLY_PENDING,
        // No se enmascara nunca: la tarjeta de QEMU se reinicia al hacerlo y
        // olvida su cola de respuestas.
        off: !REPLY_PENDING,
    };
    let sleeper = Sleeper::new(host, kernel, registers);
    // Sin enmascarar, solo un aviso por mensaje se puede dejar sin callar.
    if let Some(sleeper) = sleeper
        && fits
        && pci::message_signalled(kernel, pci)
    {
        sleeper.exclusive();
        adapter.sleep = Some(sleeper);
    }
    Some(adapter)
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
    if !(device.vendor == 0x1000 && matches!(device.id, 0x0060 | 0x0078 | 0x0079)) {
        return NOT_MINE;
    }
    match open(host, device) {
        Some(adapter) => scsi::attach(host, adapter),
        None => FAILED,
    }
}
