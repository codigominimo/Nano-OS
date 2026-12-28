//! Controlador NVMe: el primer espacio de nombres, una orden cada vez y sin
//! interrupciones. Solo admite bloques de 512 bytes.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_driver::disk::{self, Kernel, SECTOR, Sectors, memory_bar};
use nano_driver::virtio::{Bus, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const CAP: u64 = 0x00;
const CC: u64 = 0x14;
const CSTS: u64 = 0x1C;
const AQA: u64 = 0x24;
const ASQ: u64 = 0x28;
const ACQ: u64 = 0x30;
const DOORBELLS: u64 = 0x1000;

const ENTRIES: u16 = 8;
const ADMIN: u64 = 0;
const IO: u64 = 1;

const CREATE_SQ: u32 = 0x01;
const CREATE_CQ: u32 = 0x05;
const IDENTIFY: u32 = 0x06;
const FLUSH: u32 = 0x00;
const WRITE: u32 = 0x01;
const READ: u32 = 0x02;
const NAMESPACE: u32 = 1;
const TIMEOUT_MS: u64 = 10_000;

fn read(address: u64) -> u32 {
    // SAFETY: registro o cola propios, mapeados.
    unsafe { read_volatile(address as *const u32) }
}

fn write(address: u64, value: u32) {
    // SAFETY: como en `read`.
    unsafe { write_volatile(address as *mut u32, value) }
}

fn write64(address: u64, value: u64) {
    write(address, value as u32);
    write(address + 4, (value >> 32) as u32);
}

/// Una pareja de colas de envío y de finalización.
struct Queue {
    submit: u64,
    complete: u64,
    tail: u16,
    head: u16,
    phase: u32,
    doorbell: u64,
    completion_doorbell: u64,
}

impl Queue {
    fn new(kernel: &mut Kernel, base: u64, id: u64, stride: u64) -> Option<Self> {
        let doorbell = base + DOORBELLS + 2 * id * stride;
        Some(Self {
            submit: kernel.page()?,
            complete: kernel.page()?,
            tail: 0,
            head: 0,
            phase: 1,
            doorbell,
            completion_doorbell: doorbell + stride,
        })
    }

    /// Envía una orden y espera su resultado. `words` son los dobles palabra 0
    /// (código), 1 (espacio de nombres) y 10 a 12.
    fn run(&mut self, tsc_khz: u64, words: [u32; 5], data: u64) -> Option<()> {
        let [opcode, namespace, d10, d11, d12] = words;
        let mut command = [0_u32; 16];
        command[0] = opcode;
        command[1] = namespace;
        command[6] = data as u32;
        command[7] = (data >> 32) as u32;
        command[10..13].copy_from_slice(&[d10, d11, d12]);
        let slot = self.submit + u64::from(self.tail) * 64;
        // SAFETY: entrada libre de la cola propia: hay una orden como mucho.
        unsafe { (slot as *mut [u32; 16]).write_volatile(command) };
        self.tail = (self.tail + 1) % ENTRIES;
        fence(Ordering::SeqCst);
        write(self.doorbell, u32::from(self.tail));
        let status = self.complete + u64::from(self.head) * 16 + 12;
        let phase = self.phase;
        wait_ms(tsc_khz, TIMEOUT_MS, || (read(status) >> 16) & 1 == phase).ok()?;
        fence(Ordering::SeqCst);
        let result = read(status) >> 17;
        self.head = (self.head + 1) % ENTRIES;
        if self.head == 0 {
            self.phase ^= 1;
        }
        write(self.completion_doorbell, u32::from(self.head));
        (result == 0).then_some(())
    }
}

struct Namespace {
    io: Queue,
    data: u64,
    sectors: u64,
    tsc_khz: u64,
}

impl Sectors for Namespace {
    const CHUNK: usize = 4096;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio; el dispositivo no lo usa entre órdenes.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, Self::CHUNK) }
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        let blocks = (length / SECTOR) as u32 - 1;
        let opcode = if write { WRITE } else { READ };
        let words = [
            opcode,
            NAMESPACE,
            sector as u32,
            (sector >> 32) as u32,
            blocks,
        ];
        self.io.run(self.tsc_khz, words, self.data)?;
        if write {
            self.io.run(self.tsc_khz, [FLUSH, NAMESPACE, 0, 0, 0], 0)?;
        }
        Some(())
    }
}

fn open(kernel: &mut Kernel, base: u64) -> Option<Namespace> {
    let tsc_khz = kernel.tsc_khz();
    kernel.map_mmio(base, DOORBELLS).ok()?;
    let capabilities = u64::from(read(base + CAP)) | u64::from(read(base + CAP + 4)) << 32;
    let stride = 4_u64 << ((capabilities >> 32) & 0xF);
    // Cola mínima y páginas de 4 KiB.
    if (capabilities & 0xFFFF) + 1 < u64::from(ENTRIES) || (capabilities >> 48) & 0xF != 0 {
        return None;
    }
    kernel.map_mmio(base + DOORBELLS, 4 * stride).ok()?;
    // Plazo que declara el controlador, en unidades de medio segundo.
    let timeout = (((capabilities >> 24) & 0xFF) + 1) * 500;
    let ready = |wanted: u32| wait_ms(tsc_khz, timeout, || read(base + CSTS) & 1 == wanted).ok();
    write(base + CC, 0);
    ready(0)?;
    let mut admin = Queue::new(kernel, base, ADMIN, stride)?;
    let io = Queue::new(kernel, base, IO, stride)?;
    let last = u32::from(ENTRIES - 1);
    write(base + AQA, last << 16 | last);
    write64(base + ASQ, admin.submit);
    write64(base + ACQ, admin.complete);
    // Activado, con entradas de 64 y 16 bytes.
    write(base + CC, 1 | 6 << 16 | 4 << 20);
    ready(1)?;

    let id = IO as u32;
    let queue = last << 16 | id;
    admin.run(tsc_khz, [CREATE_CQ, 0, queue, 1, 0], io.complete)?;
    admin.run(tsc_khz, [CREATE_SQ, 0, queue, id << 16 | 1, 0], io.submit)?;

    let data = kernel.page()?;
    admin.run(tsc_khz, [IDENTIFY, NAMESPACE, 0, 0, 0], data)?;
    // SAFETY: el controlador acaba de escribir los 4096 bytes del marco propio.
    let identity = unsafe { &*(data as *const [u8; 4096]) };
    let sectors = u64::from_le_bytes(*identity.first_chunk()?);
    let format = 128 + usize::from(identity[26] & 0xF) * 4;
    if sectors == 0 || identity[format + 2] != 9 {
        return None;
    }
    Some(Namespace {
        io,
        data,
        sectors,
        tsc_khz,
    })
}

/// Aviso de apagado normal: el controlador guarda lo que tenga sin escribir.
extern "C" fn stop(base: u64) {
    write(base + CC, read(base + CC) & !(3 << 14) | 1 << 14);
    // Hasta que dice que ha terminado, con un tope por si no contesta.
    for _ in 0..10_000_000 {
        if (read(base + CSTS) >> 2) & 3 == 2 {
            break;
        }
        core::hint::spin_loop();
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
    if (device.class, device.subclass, device.interface) != (0x01, 0x08, 0x02) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(base) = memory_bar(&mut kernel, device.pci(), 0) else {
        return FAILED;
    };
    match open(&mut kernel, base).and_then(|namespace| disk::add(host, namespace)) {
        Some(()) => {
            (host.on_stop)(host.context, base, stop);
            OK
        }
        None => FAILED,
    }
}
