//! virtio-scsi (interfaz moderna), una petición cada vez.
#![no_std]
#![no_main]

use nano_driver::disk::Kernel;
use nano_driver::scsi::{self, Adapter};
use nano_driver::virtio::{self, DEVICE_WRITES, Queue, sleep_ms};
use nano_driver::{FAILED, Host, NOT_MINE, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const TIMEOUT_MS: u64 = 10_000;
/// La tercera cola es la de peticiones.
const REQUEST_QUEUE: u16 = 2;
const NEXT: u16 = 1;
const REQUEST: usize = 51;
const RESPONSE: usize = 108;

struct VirtioScsi {
    sleep: Option<extern "C" fn()>,
    queue: Queue,
    tsc_khz: u64,
}

impl Adapter for VirtioScsi {
    fn execute(
        &mut self,
        target: u8,
        cdb: &[u8],
        data: u64,
        length: u32,
        write: bool,
    ) -> Option<()> {
        let request = self.queue.buffer_address();
        let response = request + 64;
        // SAFETY: parte libre del marco de la cola; no hay peticiones en vuelo.
        let shared = unsafe { core::slice::from_raw_parts_mut(request as *mut u8, 64 + RESPONSE) };
        shared.fill(0);
        // LUN de un nivel: destino y LUN 0.
        shared[..4].copy_from_slice(&[1, target, 0x40, 0]);
        shared[19..19 + cdb.len()].copy_from_slice(cdb);
        shared[64 + 11] = 0xFF;
        // Lo que escribe el dispositivo va detrás de lo que lee.
        let out = (request, REQUEST as u32, 0);
        let answer = (response, RESPONSE as u32, DEVICE_WRITES);
        let chain = match (length, write) {
            (0, _) => [out, answer, out],
            (_, true) => [out, (data, length, 0), answer],
            (_, false) => [out, answer, (data, length, DEVICE_WRITES)],
        };
        let count = if length == 0 { 2 } else { 3 };
        for (slot, &(address, size, flags)) in chain[..count].iter().enumerate() {
            let next = if slot + 1 < count { NEXT } else { 0 };
            self.queue
                .describe(slot as u16, address, size, flags | next);
        }
        self.queue.publish(0);
        sleep_ms(self.sleep, self.tsc_khz, TIMEOUT_MS, || {
            self.queue.pop().is_some()
        })
        .ok()?;
        // Estado SCSI y respuesta del adaptador.
        (shared[64 + 10] == 0 && shared[64 + 11] == 0).then_some(())
    }
}

fn open(host: &Host, device: PciDevice) -> Option<VirtioScsi> {
    let kernel = &mut Kernel(host);
    use virtio::Bus;
    let tsc_khz = kernel.tsc_khz();
    let mut found = virtio::Device::open(kernel, device.pci(), 0).ok()?;
    let queue = found.queue(kernel, REQUEST_QUEUE).ok()?;
    let register =
        |_: &mut Kernel, state, handler| (host.on_interrupt)(host.context, state, handler);
    let sleeps = found.interrupts(kernel, device.pci(), REQUEST_QUEUE, register);
    found.start();
    Some(VirtioScsi {
        sleep: sleeps.then_some(host.wait),
        queue,
        tsc_khz,
    })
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
    if !(device.vendor == 0x1AF4 && matches!(device.id, 0x1004 | 0x1048)) {
        return NOT_MINE;
    }
    match open(host, device) {
        Some(adapter) => scsi::attach(host, adapter),
        None => FAILED,
    }
}
