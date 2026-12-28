//! virtio-net (interfaz moderna). Las tramas se leen sondeando; la interrupción
//! solo despierta a quien espera. Lo enlazan el lo enlazan el
//! kernel de x86-64 y el de las máquinas `virt`.

use crate::irq::Handler;
use crate::virtio::{Bus, DEVICE_WRITES, Device, Queue, SIZE, wait};
use nano_kernel::net::{FRAME_MAX, Nic};
use nano_kernel::pci;
/// `VIRTIO_NET_F_MAC`: la dirección está en la configuración.
const F_MAC: u32 = 1 << 5;
/// Cabecera virtio-net que precede a cada trama.
const HEADER: usize = 12;
const BUFFER: u32 = 2048;
const RECEIVE: u16 = 0;
const TRANSMIT: u16 = 1;

pub struct Card {
    device: Device,
    mac: [u8; 6],
    receive: Queue,
    transmit: Queue,
    /// Un marco por descriptor de recepción.
    buffers: [u64; SIZE as usize],
    output: u64,
    tsc_khz: u64,
    /// Un envío sin terminar impide reutilizar su búfer.
    stuck: bool,
}

impl Nic for Card {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        let (slot, written) = self.receive.pop()?;
        let buffer = *self.buffers.get(usize::from(slot))?;
        let length = (written as usize)
            .saturating_sub(HEADER)
            .min(frame.len())
            .min(BUFFER as usize - HEADER);
        // SAFETY: marco propio que el dispositivo ya devolvió.
        let data =
            unsafe { core::slice::from_raw_parts((buffer as usize + HEADER) as *const u8, length) };
        frame[..length].copy_from_slice(data);
        self.receive.publish(slot);
        Some(length)
    }

    fn send(&mut self, frame: &[u8]) {
        if self.stuck || frame.len() > FRAME_MAX {
            return;
        }
        // SAFETY: marco propio; no hay ningún envío en vuelo.
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(self.output as *mut u8, HEADER + FRAME_MAX) };
        buffer[..HEADER].fill(0);
        buffer[HEADER..HEADER + frame.len()].copy_from_slice(frame);
        let length = (HEADER + frame.len()) as u32;
        self.transmit.describe(0, self.output, length, 0);
        self.transmit.publish(0);
        let queue = &mut self.transmit;
        self.stuck = wait(self.tsc_khz, || queue.pop().is_some()).is_err();
    }
}

impl Card {
    /// Que avise al recibir.
    pub fn interrupts<B: Bus>(
        &mut self,
        platform: &mut B,
        pci: pci::Device,
        register: impl FnOnce(&mut B, u64, Handler) -> bool,
    ) {
        self.device.interrupts(platform, pci, RECEIVE, register);
    }
}

/// Transicional y moderno.
pub fn matches(device: pci::Device) -> bool {
    device.vendor == 0x1AF4 && matches!(device.id, 0x1000 | 0x1041)
}

pub fn open(platform: &mut impl Bus, pci: pci::Device) -> Result<Card, &'static str> {
    let mut device = Device::open(platform, pci, F_MAC)?;
    let mut receive = device.queue(platform, RECEIVE)?;
    let transmit = device.queue(platform, TRANSMIT)?;
    let mut frame = || platform.page().ok_or("out of memory for the network");
    let mut buffers = [0; SIZE as usize];
    for buffer in &mut buffers {
        *buffer = frame()?;
    }
    let output = frame()?;
    let mac = *device
        .config_u64()
        .ok_or("no MAC address")?
        .to_le_bytes()
        .first_chunk()
        .ok_or("no MAC address")?;
    device.start();
    for (slot, &buffer) in buffers.iter().enumerate() {
        receive.describe(slot as u16, buffer, BUFFER, DEVICE_WRITES);
        receive.publish(slot as u16);
    }
    Ok(Card {
        device,
        mac,
        receive,
        transmit,
        buffers,
        output,
        tsc_khz: platform.tsc_khz(),
        stuck: false,
    })
}
