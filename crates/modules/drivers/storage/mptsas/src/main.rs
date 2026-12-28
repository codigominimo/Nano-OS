//! Controladoras LSI SAS de la familia Fusion-MPT (1064 y 1068), una orden
//! cada vez y sin interrupciones.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_driver::disk::{Kernel, memory_bar};
use nano_driver::scsi::{self, Adapter};
use nano_driver::sleep::{self, Registers, Sleeper};
use nano_driver::virtio::{Bus, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, PciDevice, VERSION};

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

const DOORBELL: u64 = 0x00;
const INTERRUPTS: u64 = 0x30;
const MASK: u64 = 0x34;
const REQUESTS: u64 = 0x40;
const REPLIES: u64 = 0x44;

const RESET: u32 = 0x40 << 24;
const HANDSHAKE: u32 = 0x42 << 24;
const READY: u32 = 1;
const DOORBELL_DONE: u32 = 1;
const BUSY: u32 = 1 << 31;
const EMPTY: u32 = u32::MAX;
/// Hay respuestas en la cola.
const REPLY_PENDING: u32 = 1 << 3;
const REPLY_FRAME: u64 = 128;
const CONTEXT: u32 = 0x0000_6E61;

// En el marco: petición, sense y marcos de respuesta.
const SENSE: u64 = 256;
const FRAMES: u64 = 1024;

struct Fusion {
    sleep: Option<Sleeper>,
    base: u64,
    page: u64,
    tsc_khz: u64,
}

impl Fusion {
    fn until(&self, ready: impl Fn(u32) -> bool) -> Option<()> {
        let status = self.base + INTERRUPTS;
        wait_ms(self.tsc_khz, TIMEOUT_MS, || ready(read(status))).ok()
    }

    /// Siguiente palabra de 16 bits de la respuesta por el timbre.
    fn word(&self) -> Option<u16> {
        self.until(|status| status & DOORBELL_DONE != 0)?;
        let value = read(self.base + DOORBELL) as u16;
        write(self.base + INTERRUPTS, 0);
        Some(value)
    }

    /// Envía un mensaje de control por el timbre y comprueba su estado.
    fn message(&self, words: &[u32]) -> Option<()> {
        write(self.base + INTERRUPTS, 0);
        write(self.base + DOORBELL, HANDSHAKE | (words.len() as u32) << 16);
        self.until(|status| status & DOORBELL_DONE != 0)?;
        write(self.base + INTERRUPTS, 0);
        self.until(|status| status & BUSY == 0)?;
        for &value in words {
            write(self.base + DOORBELL, value);
            self.until(|status| status & BUSY == 0)?;
        }
        let mut reply = [0_u16; 32];
        reply[0] = self.word()?;
        reply[1] = self.word()?;
        // La longitud va en palabras de 32 bits.
        let length = usize::from(reply[1] & 0xFF) * 2;
        for slot in 2..length {
            let value = self.word()?;
            if let Some(entry) = reply.get_mut(slot) {
                *entry = value;
            }
        }
        self.until(|status| status & DOORBELL_DONE != 0)?;
        write(self.base + INTERRUPTS, 0);
        // `IOCStatus`.
        (length > 7 && reply[7] & 0x7FFF == 0).then_some(())
    }
}

impl Adapter for Fusion {
    fn execute(
        &mut self,
        target: u8,
        cdb: &[u8],
        data: u64,
        length: u32,
        write_: bool,
    ) -> Option<()> {
        if data >> 32 != 0 {
            return None;
        }
        // SAFETY: no hay ninguna orden en vuelo; los marcos de respuesta no se tocan.
        let frame = unsafe { bytes(self.page) };
        frame[..64].fill(0);
        frame[0] = target;
        frame[4] = cdb.len() as u8;
        frame[5] = 96;
        frame[8..12].copy_from_slice(&CONTEXT.to_le_bytes());
        let control: u32 = match (length, write_) {
            (0, _) => 0,
            (_, true) => 0x0100_0000,
            (_, false) => 0x0200_0000,
        };
        frame[20..24].copy_from_slice(&control.to_le_bytes());
        frame[24..24 + cdb.len()].copy_from_slice(cdb);
        frame[40..44].copy_from_slice(&length.to_le_bytes());
        frame[44..48].copy_from_slice(&((self.page + SENSE) as u32).to_le_bytes());
        // Un único tramo simple, el último.
        let direction = if write_ { 0x04 } else { 0 };
        let flags = (0xD1 | direction) << 24 | length;
        frame[48..52].copy_from_slice(&flags.to_le_bytes());
        frame[52..56].copy_from_slice(&(data as u32).to_le_bytes());
        fence(Ordering::SeqCst);
        sleep::arm(self.sleep);
        write(self.base + REQUESTS, self.page as u32);
        let mut reply = EMPTY;
        sleep::until(self.sleep, self.tsc_khz, TIMEOUT_MS, || {
            reply = read(self.base + REPLIES);
            reply != EMPTY
        })?;
        fence(Ordering::SeqCst);
        if reply & BUSY != 0 {
            // Error: la respuesta completa está en un marco, que se devuelve.
            write(self.base + REPLIES, reply << 1);
            return None;
        }
        (reply == CONTEXT).then_some(())
    }
}

fn open(host: &Host, device: PciDevice) -> Option<Fusion> {
    let kernel = &mut Kernel(host);
    // La BAR 0 son puertos.
    let base = memory_bar(kernel, device.pci(), 1)?;
    kernel.map_mmio(base, 0x1000).ok()?;
    let tsc_khz = kernel.tsc_khz();
    let page = kernel.page()?;
    if page >> 32 != 0 {
        return None;
    }
    let mut adapter = Fusion {
        sleep: None,
        base,
        page,
        tsc_khz,
    };
    write(base + MASK, 0xFFFF_FFFF);
    write(base + DOORBELL, RESET);
    wait_ms(tsc_khz, TIMEOUT_MS, || read(base + DOORBELL) >> 28 == READY).ok()?;
    // IOCInit: quien inicia es el controlador del anfitrión, un bus.
    let init = [
        0x0200_0004,
        0x0001_0000,
        0,
        REPLY_FRAME as u32,
        0,
        0,
        0x0105_0000,
    ];
    adapter.message(&init)?;
    // PortEnable.
    adapter.message(&[0x0600_0000, 0, 0])?;
    for index in 0..4 {
        write(base + REPLIES, (page + FRAMES + index * REPLY_FRAME) as u32);
    }
    // Después del saludo, que se hace sondeando.
    let registers = Registers {
        status: base + INTERRUPTS,
        pending: REPLY_PENDING,
        enable: base + MASK,
        on: !REPLY_PENDING,
        off: u32::MAX,
    };
    adapter.sleep = Sleeper::new(host, kernel, registers);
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
    if !(device.vendor == 0x1000 && matches!(device.id, 0x0054 | 0x0056 | 0x0058)) {
        return NOT_MINE;
    }
    match open(host, device) {
        Some(adapter) => scsi::attach(host, adapter),
        None => FAILED,
    }
}
