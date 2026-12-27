//! `virtio-gpu`: la pantalla de máquinas virtuales. La imagen vive en la RAM
//! del invitado, con la resolución que pide el anfitrión, y hay que avisar al
//! dispositivo de cada cambio.

use super::Platform;
use crate::Exclusive;
use crate::cpu::rdtsc;
use crate::serial::Serial;
use crate::uefi::Display;
use alloc::boxed::Box;
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_driver::virtio::{Part, Transport};
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

const SCREEN: Capability = Capability {
    name: "screen",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-gpu",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[SCREEN],
    requires: &[super::virtio_pci::TRANSPORT],
    depends: &[],
    conflicts: &[],
    hardware: &[(0x1AF4, 0x1050)],
    classes: &[],
    ram_kib: 16 * 1024,
};

const GET_DISPLAY_INFO: u32 = 0x100;
const RESOURCE_CREATE_2D: u32 = 0x101;
const SET_SCANOUT: u32 = 0x103;
const RESOURCE_FLUSH: u32 = 0x104;
const TRANSFER_TO_HOST_2D: u32 = 0x105;
const ATTACH_BACKING: u32 = 0x106;
const DONE: u32 = 0x1100;
const DISPLAY_INFO: u32 = 0x1101;
/// Azul, verde, rojo y un byte sin uso.
const BGRX: u32 = 2;

/// La respuesta va a continuación de la petición.
const REPLY: u64 = 64;
/// Lo que admite un proceso como pantalla.
const MAX_BYTES: u64 = 16 << 20;

struct Screen {
    transport: Transport,
    display: Display,
    /// Ciclos de la última presentación y mínimo entre dos.
    shown: u64,
    pause: u64,
}

static SCREENS: Exclusive<Option<Screen>> = Exclusive(UnsafeCell::new(None));

/// Envía `words` tras la cabecera y devuelve el tipo de la respuesta.
fn command(
    transport: &mut Transport,
    kind: u32,
    words: &[u32],
    reply: u32,
) -> Result<u32, &'static str> {
    let buffer = transport.buffer();
    let length = 24 + words.len() * 4;
    buffer[..length].fill(0);
    buffer[..4].copy_from_slice(&kind.to_le_bytes());
    for (to, word) in buffer[24..length]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(words)
    {
        *to = word.to_le_bytes();
    }
    transport.request(&[
        Part {
            offset: 0,
            length: length as u32,
            device_writes: false,
        },
        Part {
            offset: REPLY,
            length: reply,
            device_writes: true,
        },
    ])?;
    word(transport, 0)
}

fn word(transport: &mut Transport, at: usize) -> Result<u32, &'static str> {
    let at = REPLY as usize + at;
    let found = transport.buffer()[at..].first_chunk();
    found.map(|b| u32::from_le_bytes(*b)).ok_or("short reply")
}

fn done(transport: &mut Transport, kind: u32, words: &[u32]) -> Result<(), &'static str> {
    match command(transport, kind, words, 24)? {
        DONE => Ok(()),
        _ => Err("the display rejects a command"),
    }
}

impl Screen {
    fn present(&mut self) -> Result<(), &'static str> {
        self.shown = rdtsc();
        let (width, height) = (self.display.width, self.display.height);
        let whole = [0, 0, width, height];
        let transfer = [whole[0], whole[1], whole[2], whole[3], 0, 0, 1, 0];
        done(&mut self.transport, TRANSFER_TO_HOST_2D, &transfer)?;
        let flush = [0, 0, width, height, 1, 0];
        done(&mut self.transport, RESOURCE_FLUSH, &flush)
    }
}

/// La pantalla que ofrece el controlador, si arrancó.
pub fn display() -> Option<Display> {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    unsafe { (*SCREENS.0.get()).as_ref().map(|s| s.display) }
}

/// Lleva a la pantalla lo dibujado. Sin `now`, como mucho unas 30 veces por
/// segundo: se puede llamar en cada sondeo.
pub fn present(now: bool) {
    // SAFETY: como en `display`.
    let found = unsafe { &mut *SCREENS.0.get() };
    if let Some(screen) = found
        && (now || rdtsc().wrapping_sub(screen.shown) >= screen.pause)
        && screen.present().is_err()
    {
        // Un dispositivo que deja de responder no frena al resto.
        *found = None;
    }
}

struct Driver;

pub fn load<'a>() -> Box<dyn Module<Platform<'a>>> {
    Box::new(Driver)
}

impl<'a> Module<Platform<'a>> for Driver {
    fn start(
        &mut self,
        platform: &mut Platform<'a>,
        devices: &[pci::Device],
    ) -> Result<(), &'static str> {
        let Some(&found) = devices.first() else {
            return Ok(());
        };
        let mut transport = Transport::open(platform, found)?;
        // Cabecera y dieciséis salidas de 24 bytes; la primera es la que vale.
        if command(&mut transport, GET_DISPLAY_INFO, &[], 408)? != DISPLAY_INFO {
            return Err("the display does not describe itself");
        }
        let preferred = (word(&mut transport, 32)?, word(&mut transport, 36)?);
        let fits = |(w, h): (u32, u32)| {
            w >= 640 && h >= 480 && u64::from(w) * u64::from(h) * 4 <= MAX_BYTES
        };
        let (width, height) = Some(preferred)
            .filter(|&size| fits(size))
            .unwrap_or((1024, 768));
        let bytes = width * height * 4;
        let base = platform
            .frames
            .alloc_contiguous(bytes.div_ceil(4096) as usize)
            .ok_or("out of memory for the screen")?;
        // SAFETY: marcos recién reservados y mapeados en identidad.
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, bytes as usize) };

        done(
            &mut transport,
            RESOURCE_CREATE_2D,
            &[1, BGRX, width, height],
        )?;
        let backing = [1, 1, base as u32, (base >> 32) as u32, bytes, 0];
        done(&mut transport, ATTACH_BACKING, &backing)?;
        done(&mut transport, SET_SCANOUT, &[0, 0, width, height, 0, 1])?;

        let mut screen = Screen {
            transport,
            display: Display {
                base,
                width,
                height,
                stride: width,
                bgr: true,
            },
            shown: 0,
            pause: platform.tsc_khz * 33,
        };
        screen.present()?;
        let _ = writeln!(Serial, "NANO screen=virtio-gpu {width}x{height}");
        // SAFETY: nadie dibuja en esta pantalla todavía.
        unsafe { *SCREENS.0.get() = Some(screen) };
        Ok(())
    }
}
