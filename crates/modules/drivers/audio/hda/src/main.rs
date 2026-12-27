//! Intel HD Audio: prepara el códec y hace sonar un tono corto al arrancar.
//! Aún no hay interfaz para que los programas reproduzcan sonido.
#![no_std]
#![no_main]

use core::arch::x86_64::_rdtsc;
use core::ptr::{read_volatile, write_volatile};
use nano_driver::disk::{Kernel, memory_bar};
use nano_driver::virtio::Bus;
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

// Registros del controlador.
const GCAP: u64 = 0x00;
const GCTL: u64 = 0x08;
const STATESTS: u64 = 0x0E;
// Órdenes inmediatas al códec, sin anillos.
const COMMAND: u64 = 0x60;
const RESPONSE: u64 = 0x64;
const STATE: u64 = 0x68;
const STREAMS: u64 = 0x80;

/// 48 kHz, 16 bits, estéreo.
const FORMAT: u16 = 0x0011;
const STREAM: u32 = 1;

struct Card {
    base: u64,
    khz: u64,
    codec: u32,
}

impl Card {
    fn read32(&self, at: u64) -> u32 {
        // SAFETY: registro mapeado del controlador.
        unsafe { read_volatile((self.base + at) as *const u32) }
    }

    fn read16(&self, at: u64) -> u16 {
        // SAFETY: como en `read32`.
        unsafe { read_volatile((self.base + at) as *const u16) }
    }

    fn write32(&self, at: u64, value: u32) {
        // SAFETY: como en `read32`.
        unsafe { write_volatile((self.base + at) as *mut u32, value) };
    }

    fn write16(&self, at: u64, value: u16) {
        // SAFETY: como en `read32`.
        unsafe { write_volatile((self.base + at) as *mut u16, value) };
    }

    fn pause(&self, microseconds: u64) {
        // SAFETY: instrucción siempre disponible en x86-64.
        let end = unsafe { _rdtsc() } + self.khz * microseconds / 1000;
        // SAFETY: como la anterior.
        while unsafe { _rdtsc() } < end {
            core::hint::spin_loop();
        }
    }

    fn until(&self, mut ready: impl FnMut() -> bool) -> bool {
        for _ in 0..10_000 {
            if ready() {
                return true;
            }
            self.pause(10);
        }
        false
    }

    /// Envía una orden al nodo y devuelve la respuesta.
    fn verb(&self, node: u32, verb: u32) -> Option<u32> {
        self.until(|| self.read16(STATE) & 1 == 0).then_some(())?;
        // El bit de respuesta se borra escribiendo un uno.
        self.write16(STATE, 2);
        self.write32(COMMAND, self.codec << 28 | node << 20 | verb);
        self.write16(STATE, 1);
        self.until(|| self.read16(STATE) & 2 != 0)
            .then(|| self.read32(RESPONSE))
    }

    fn parameter(&self, node: u32, which: u32) -> u32 {
        self.verb(node, 0xF_0000 | which).unwrap_or(0)
    }

    /// Primer nodo hijo y cuántos son.
    fn children(&self, node: u32) -> (u32, u32) {
        let value = self.parameter(node, 4);
        (value >> 16 & 0xFF, value & 0xFF)
    }

    fn kind(&self, node: u32) -> u32 {
        self.parameter(node, 9) >> 20 & 0xF
    }

    /// La entrada `index` de la lista de conexiones, sin expandir rangos.
    fn connection(&self, node: u32, index: u32) -> u32 {
        let long = self.parameter(node, 0xE) & 0x80 != 0;
        let (per, bits) = if long { (2, 16) } else { (4, 8) };
        let value = self.verb(node, 0xF_0200 | (index / per * per)).unwrap_or(0);
        let mask = (1 << (bits - 1)) - 1;
        value >> (index % per * bits) & mask
    }

    /// Enciende el nodo y abre su amplificador de salida al máximo sin ganar.
    fn open_output(&self, node: u32) {
        self.verb(node, 0x7_0500);
        let mut amplifier = self.parameter(node, 0x12);
        if amplifier == 0 {
            // Sin valores propios valen los del grupo de función.
            amplifier = self.parameter(1, 0x12);
        }
        // Izquierda y derecha, sin silencio y a 0 dB.
        self.verb(node, 0x3_B000 | (amplifier & 0x7F));
    }

    /// Busca un conversor desde `node` y deja abierto el camino hasta él.
    fn route(&self, node: u32, depth: u32) -> Option<u32> {
        self.open_output(node);
        if self.kind(node) == 0 {
            return Some(node);
        }
        if depth == 0 {
            return None;
        }
        let count = self.parameter(node, 0xE) & 0x7F;
        for index in 0..count {
            let next = self.connection(node, index);
            if let Some(converter) = self.route(next, depth - 1) {
                // Un selector o una salida eligen entrada; un mezclador la abre.
                if self.kind(node) == 2 {
                    self.verb(node, 0x3_7000 | index << 8);
                } else if count > 1 {
                    self.verb(node, 0x7_0100 | index);
                }
                return Some(converter);
            }
        }
        None
    }

    /// Activa altavoz, auriculares y línea; devuelve cuántas salidas quedan.
    fn outputs(&self) -> u32 {
        let mut ready = 0;
        let (first, groups) = self.children(0);
        for group in first..first + groups {
            if self.parameter(group, 5) & 0xFF != 1 {
                continue;
            }
            self.verb(group, 0x7_0500);
            let (start, count) = self.children(group);
            for pin in start..start + count {
                // Un terminal con capacidad de salida y algo conectado.
                if self.kind(pin) != 4 || self.parameter(pin, 0xC) & 0x10 == 0 {
                    continue;
                }
                let setting = self.verb(pin, 0xF_1C00).unwrap_or(0);
                if setting >> 30 == 1 || setting >> 20 & 0xF > 2 {
                    continue;
                }
                let Some(converter) = self.route(pin, 3) else {
                    continue;
                };
                // Salida activada, con el amplificador de auriculares.
                self.verb(pin, 0x7_07C0);
                // Amplificador externo (EAPD).
                self.verb(pin, 0x7_0C02);
                self.verb(converter, 0x7_0600 | STREAM << 4);
                self.verb(converter, 0x2_0000 | u32::from(FORMAT));
                ready += 1;
            }
        }
        ready
    }

    /// Reproduce una onda cuadrada suave durante un quinto de segundo.
    fn tone(&self, page: u64) -> bool {
        const BYTES: u32 = 2048;
        let samples = page as *mut i16;
        for frame in 0..BYTES / 4 {
            let value = if frame / 64 % 2 == 0 { 3000 } else { -3000 };
            for channel in 0..2 {
                // SAFETY: la primera mitad de un marco propio.
                unsafe { write_volatile(samples.add((frame * 2 + channel) as usize), value) };
            }
        }
        // La lista pide al menos dos entradas: las dos, el mismo sonido.
        let list = page + u64::from(BYTES);
        for entry in 0..2 {
            let at = (list + entry * 16) as *mut u64;
            // SAFETY: la segunda mitad del mismo marco.
            unsafe {
                write_volatile(at, page);
                write_volatile(at.add(1), u64::from(BYTES));
            }
        }
        // El primer flujo de salida va detrás de los de entrada.
        let inputs = u64::from(self.read16(GCAP) >> 8 & 0xF);
        let stream = STREAMS + inputs * 0x20;
        self.write32(stream, 1);
        if !self.until(|| self.read32(stream) & 1 != 0) {
            return false;
        }
        self.write32(stream, 0);
        if !self.until(|| self.read32(stream) & 1 == 0) {
            return false;
        }
        self.write32(stream + 0x08, BYTES * 2);
        self.write16(stream + 0x0C, 1);
        self.write16(stream + 0x12, FORMAT);
        self.write32(stream + 0x18, list as u32);
        self.write32(stream + 0x1C, (list >> 32) as u32);
        self.write32(stream, STREAM << 20 | 2);
        self.pause(200_000);
        // La posición avanza solo si el controlador está leyendo.
        let played = self.read32(stream + 0x04) != 0;
        self.write32(stream, STREAM << 20);
        played
    }

    /// Saca el controlador del reinicio y devuelve los códecs presentes.
    fn reset(&self) -> Option<u16> {
        self.write32(GCTL, self.read32(GCTL) & !1);
        self.until(|| self.read32(GCTL) & 1 == 0).then_some(())?;
        self.pause(100);
        self.write32(GCTL, self.read32(GCTL) | 1);
        self.until(|| self.read32(GCTL) & 1 != 0).then_some(())?;
        // Los códecs tardan en anunciarse.
        self.pause(1000);
        Some(self.read16(STATESTS))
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
    if (device.class, device.subclass) != (4, 3) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(base) = memory_bar(&mut kernel, device.pci(), 0) else {
        return FAILED;
    };
    if kernel.map_mmio(base, 0x4000).is_err() {
        return FAILED;
    }
    let Some(page) = kernel.page() else {
        return FAILED;
    };
    let mut card = Card {
        base,
        khz: host.tsc_khz.max(1),
        codec: 0,
    };
    let Some(present) = card.reset() else {
        return FAILED;
    };
    // Puede haber varios códecs (el de HDMI no tiene altavoz).
    for codec in 0..15 {
        if present & 1 << codec == 0 {
            continue;
        }
        card.codec = codec;
        if card.outputs() > 0 {
            return if card.tone(page) { OK } else { FAILED };
        }
    }
    FAILED
}
