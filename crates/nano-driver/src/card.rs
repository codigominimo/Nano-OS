//! Lo que comparten los controladores de red cableada: registros en memoria,
//! anillos de descriptores de 16 bytes y el búfer de cada uno.

use crate::disk::memory_bar;
use crate::virtio::{Bus, wait_ms};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_kernel::pci;

/// Cada búfer es un marco, de sobra para una trama.
pub const BUFFER: usize = 2048;
/// La negociación del enlace tarda unos segundos en hardware real.
const LINK_MS: u64 = 5000;

#[derive(Clone, Copy)]
pub struct Registers(u64);

impl Registers {
    /// Activa el dispositivo y mapea `length` bytes de su BAR `bar`.
    pub fn open(
        platform: &mut impl Bus,
        device: pci::Device,
        bar: u8,
        length: u64,
    ) -> Result<Self, &'static str> {
        let base = memory_bar(platform, device, bar).ok_or("no memory registers")?;
        platform.map_mmio(base, length)?;
        Ok(Self(base))
    }

    /// La dirección de un registro, para el manejador de su interrupción.
    pub fn address(self, at: u64) -> u64 {
        self.0 + at
    }

    pub fn read8(self, at: u64) -> u8 {
        // SAFETY: registro mapeado sin caché; `open` cubre los que se usan.
        unsafe { read_volatile((self.0 + at) as *const u8) }
    }

    pub fn read32(self, at: u64) -> u32 {
        // SAFETY: como en `read8`.
        unsafe { read_volatile((self.0 + at) as *const u32) }
    }

    pub fn write8(self, at: u64, value: u8) {
        // SAFETY: como en `read8`.
        unsafe { write_volatile((self.0 + at) as *mut u8, value) }
    }

    pub fn write16(self, at: u64, value: u16) {
        // SAFETY: como en `read8`.
        unsafe { write_volatile((self.0 + at) as *mut u16, value) }
    }

    pub fn write32(self, at: u64, value: u32) {
        // SAFETY: como en `read8`.
        unsafe { write_volatile((self.0 + at) as *mut u32, value) }
    }

    /// Una dirección de 64 bits, primero la mitad baja.
    pub fn write64(self, at: u64, value: u64) {
        self.write32(at, value as u32);
        self.write32(at + 4, (value >> 32) as u32);
    }
}

/// Manejador para un registro de causas que se borra al leerlo.
pub extern "C" fn read_clears(cause: u64) -> bool {
    // SAFETY: registro mapeado que entregó la tarjeta al registrar.
    let value = unsafe { read_volatile(cause as *const u32) };
    value != 0 && value != u32::MAX
}

/// Manejador para causas de 16 bits que se borran escribiéndolas.
pub extern "C" fn write_clears16(cause: u64) -> bool {
    // SAFETY: como en `read_clears`.
    unsafe {
        let value = read_volatile(cause as *const u16);
        write_volatile(cause as *mut u16, value);
        value != 0 && value != u16::MAX
    }
}

/// Como [`write_clears16`], con un registro de 32 bits.
pub extern "C" fn write_clears32(cause: u64) -> bool {
    // SAFETY: como en `read_clears`.
    unsafe {
        let value = read_volatile(cause as *const u32);
        write_volatile(cause as *mut u32, value);
        value != 0 && value != u32::MAX
    }
}

/// Espera a que `ready`; si no llega a tiempo, se sigue igual.
pub fn settle(tsc_khz: u64, milliseconds: u64, ready: impl FnMut() -> bool) -> bool {
    wait_ms(tsc_khz, milliseconds, ready).is_ok()
}

pub fn link(tsc_khz: u64, up: impl FnMut() -> bool) {
    settle(tsc_khz, LINK_MS, up);
}

/// Un anillo de `N` descriptores, cada uno con su búfer.
pub struct Ring<const N: usize> {
    pub base: u64,
    pub buffers: [u64; N],
    /// Siguiente descriptor que toca mirar o usar.
    pub next: usize,
}

impl<const N: usize> Ring<N> {
    pub fn new(platform: &mut impl Bus) -> Result<Self, &'static str> {
        const { assert!(N * 16 <= 4096) };
        let mut frame = || -> Result<u64, &'static str> {
            let frame = platform.page().ok_or("out of memory for the network")?;
            // SAFETY: marco libre recién reservado y mapeado en identidad.
            unsafe { core::ptr::write_bytes(frame as *mut u8, 0, 4096) };
            Ok(frame)
        };
        let base = frame()?;
        let mut buffers = [0; N];
        for buffer in &mut buffers {
            *buffer = frame()?;
        }
        Ok(Self {
            base,
            buffers,
            next: 0,
        })
    }

    /// El descriptor `index` como cuatro dobles palabras.
    pub fn get(&self, index: usize) -> [u32; 4] {
        // SAFETY: `index < N`, dentro del marco del anillo.
        let words = unsafe { read_volatile((self.base as *const [u32; 4]).add(index)) };
        fence(Ordering::SeqCst);
        words
    }

    /// Escribe el descriptor `index`; la palabra 0 queda la última, porque en
    /// ella va la marca que lo entrega en algunas tarjetas.
    pub fn set(&mut self, index: usize, words: [u32; 4]) {
        let at = (self.base as usize + index * 16) as *mut u32;
        // SAFETY: como en `get`.
        unsafe {
            for (word, &value) in words.iter().enumerate().skip(1) {
                write_volatile(at.add(word), value);
            }
            fence(Ordering::SeqCst);
            write_volatile(at, words[0]);
        }
        fence(Ordering::SeqCst);
    }

    /// Cambia una sola palabra: la que entrega el descriptor, si no es la 0.
    pub fn publish(&mut self, index: usize, word: usize, value: u32) {
        let at = (self.base as usize + index * 16 + word * 4) as *mut u32;
        fence(Ordering::SeqCst);
        // SAFETY: como en `get`; `word < 4`.
        unsafe { write_volatile(at, value) }
        fence(Ordering::SeqCst);
    }

    /// Los primeros `length` bytes del búfer `index`.
    pub fn buffer(&mut self, index: usize, length: usize) -> &mut [u8] {
        // SAFETY: marco propio que el dispositivo no está usando.
        unsafe { core::slice::from_raw_parts_mut(self.buffers[index] as *mut u8, length) }
    }

    pub fn advance(&mut self) {
        self.next = (self.next + 1) % N;
    }
}
