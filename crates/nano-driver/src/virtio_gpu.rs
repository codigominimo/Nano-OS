//! `virtio-gpu` en dos dimensiones: la imagen vive en la RAM del invitado y hay
//! que avisar al dispositivo de cada cambio. Cada kernel reserva esa memoria.

use crate::virtio::{Bus, Part, Transport};
use nano_kernel::pci;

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

pub struct Gpu {
    transport: Transport,
    /// Los que pide el anfitrión.
    pub width: u32,
    pub height: u32,
}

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

impl Gpu {
    pub fn open(bus: &mut impl Bus, device: pci::Device) -> Result<Self, &'static str> {
        let mut transport = Transport::open(bus, device)?;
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
        Ok(Self {
            transport,
            width,
            height,
        })
    }

    /// Bytes de la imagen: cuatro por punto, sin relleno entre filas.
    pub fn bytes(&self) -> u32 {
        self.width * self.height * 4
    }

    /// Usa como pantalla la memoria contigua de `base`, de `bytes` bytes.
    pub fn attach(&mut self, base: u64) -> Result<(), &'static str> {
        let (width, height, bytes) = (self.width, self.height, self.bytes());
        done(
            &mut self.transport,
            RESOURCE_CREATE_2D,
            &[1, BGRX, width, height],
        )?;
        let backing = [1, 1, base as u32, (base >> 32) as u32, bytes, 0];
        done(&mut self.transport, ATTACH_BACKING, &backing)?;
        done(
            &mut self.transport,
            SET_SCANOUT,
            &[0, 0, width, height, 0, 1],
        )
    }

    /// Lleva a la pantalla lo que haya en la memoria.
    pub fn present(&mut self) -> Result<(), &'static str> {
        let (width, height) = (self.width, self.height);
        let transfer = [0, 0, width, height, 0, 0, 1, 0];
        done(&mut self.transport, TRANSFER_TO_HOST_2D, &transfer)?;
        let flush = [0, 0, width, height, 1, 0];
        done(&mut self.transport, RESOURCE_FLUSH, &flush)
    }
}
