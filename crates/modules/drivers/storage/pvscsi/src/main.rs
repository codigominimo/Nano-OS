//! VMware Paravirtual SCSI, una orden cada vez y sin interrupciones.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_driver::disk::{Kernel, memory_bar};
use nano_driver::scsi::{self, Adapter};
use nano_driver::sleep::{self, Registers, Sleeper};
use nano_driver::virtio::Bus;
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

const COMMAND: u64 = 0x0000;
const COMMAND_DATA: u64 = 0x0004;
const KICK: u64 = 0x3014;
const INTR_STATUS: u64 = 0x100C;
const INTR_MASK: u64 = 0x2010;
/// Las dos causas de finalización.
const COMPLETED: u32 = 3;
const ADAPTER_RESET: u32 = 1;
const SETUP_RINGS: u32 = 3;
const TO_HOST: u32 = 0x08;
const TO_DEVICE: u32 = 0x10;

struct Pvscsi {
    sleep: Option<Sleeper>,
    base: u64,
    /// Índices de los anillos.
    state: u64,
    requests: u64,
    completions: u64,
    sense: u64,
    tsc_khz: u64,
}

impl Adapter for Pvscsi {
    fn execute(
        &mut self,
        target: u8,
        cdb: &[u8],
        data: u64,
        length: u32,
        write_: bool,
    ) -> Option<()> {
        let produced = read(self.state);
        let consumed = read(self.state + 16);
        let slots = 1 << read(self.state + 8);
        let slot = self.requests + u64::from(produced % slots) * 128;
        // SAFETY: entrada libre del anillo propio: hay una orden como mucho.
        let request = unsafe { core::slice::from_raw_parts_mut(slot as *mut u8, 128) };
        request.fill(0);
        request[8..16].copy_from_slice(&data.to_le_bytes());
        request[16..24].copy_from_slice(&u64::from(length).to_le_bytes());
        request[24..32].copy_from_slice(&self.sense.to_le_bytes());
        request[32..36].copy_from_slice(&96_u32.to_le_bytes());
        let flags = if write_ { TO_DEVICE } else { TO_HOST };
        request[36..40].copy_from_slice(&flags.to_le_bytes());
        request[40..40 + cdb.len()].copy_from_slice(cdb);
        request[56] = cdb.len() as u8;
        // Etiqueta simple y destino.
        request[65] = 0x20;
        request[67] = target;
        fence(Ordering::SeqCst);
        write(self.state, produced.wrapping_add(1));
        fence(Ordering::SeqCst);
        write(self.base + INTR_STATUS, COMPLETED);
        sleep::arm(self.sleep);
        write(self.base + KICK, 0);
        let done = self.state + 12;
        sleep::until(self.sleep, self.tsc_khz, TIMEOUT_MS, || {
            read(done) != consumed
        })?;
        fence(Ordering::SeqCst);
        let entries = 1 << read(self.state + 20);
        let result = self.completions + u64::from(consumed % entries) * 32;
        // Estado del adaptador y estado SCSI, juntos.
        let status = read(result + 20);
        write(self.state + 16, consumed.wrapping_add(1));
        (status == 0).then_some(())
    }
}

fn open(host: &Host, device: PciDevice) -> Option<Pvscsi> {
    let kernel = &mut Kernel(host);
    let base = memory_bar(kernel, device.pci(), 0)?;
    kernel.map_mmio(base, 0x8000).ok()?;
    let mut adapter = Pvscsi {
        sleep: None,
        base,
        state: kernel.page()?,
        requests: kernel.page()?,
        completions: kernel.page()?,
        sense: kernel.page()?,
        tsc_khz: kernel.tsc_khz(),
    };
    for page in [adapter.state, adapter.requests, adapter.completions] {
        // SAFETY: marco recién reservado.
        unsafe { bytes(page) }.fill(0);
    }
    write(base + COMMAND, ADAPTER_RESET);
    // Una página por anillo y la de estado, por número de marco.
    let mut setup = [0_u32; 132];
    setup[0] = 1;
    setup[1] = 1;
    for (at, page) in [
        (2, adapter.state),
        (4, adapter.requests),
        (68, adapter.completions),
    ] {
        setup[at] = (page >> 12) as u32;
        setup[at + 1] = (page >> 44) as u32;
    }
    write(base + COMMAND, SETUP_RINGS);
    for value in setup {
        write(base + COMMAND_DATA, value);
    }
    let registers = Registers {
        status: base + INTR_STATUS,
        pending: COMPLETED,
        enable: base + INTR_MASK,
        on: COMPLETED,
        off: 0,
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
    if !((device.vendor, device.id) == (0x15AD, 0x07C0)) {
        return NOT_MINE;
    }
    match open(host, device) {
        Some(adapter) => scsi::attach(host, adapter),
        None => FAILED,
    }
}
