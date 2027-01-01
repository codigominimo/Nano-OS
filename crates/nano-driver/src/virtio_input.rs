//! `virtio-input`: teclado, ratón y tableta de máquinas virtuales. Sus códigos
//! son los de Linux, que en las teclas normales coinciden con los de PS/2.

use crate::virtio::{self, Bus, DEVICE_WRITES, Queue};
use nano_abi::input::Event;
use nano_kernel::input::Decoder;
use nano_kernel::pci;

/// Eventos en vuelo, de ocho bytes cada uno.
const SLOTS: u16 = 8;
const EVENT: u32 = 8;

const SYNC: u16 = 0;
const KEY: u16 = 1;
const RELATIVE: u16 = 2;
const ABSOLUTE: u16 = 3;

pub struct Device {
    queue: Queue,
    decoder: Decoder,
    /// Lo acumulado hasta el evento de sincronía.
    moved: (i32, i32),
    at: (u16, u16),
    buttons: u8,
    absolute: bool,
    changed: bool,
}

impl Device {
    fn apply(&mut self, kind: u16, code: u16, value: u32, event: &mut impl FnMut(Event)) {
        match kind {
            KEY => {
                if let Some(button) = code.checked_sub(0x110).filter(|&b| b < 3) {
                    let bit = 1 << button;
                    self.buttons = self.buttons & !bit | if value != 0 { bit } else { 0 };
                    self.changed = true;
                    return;
                }
                let released = if value == 0 { 0x80 } else { 0 };
                // AltGr es en PS/2 una tecla extendida.
                let (prefix, scan) = match code {
                    100 => (Some(0xE0), 0x38),
                    code if code < 0x80 => (None, code as u8),
                    _ => return,
                };
                if let Some(prefix) = prefix {
                    self.decoder.keyboard(prefix);
                }
                if let Some(key) = self.decoder.keyboard(scan | released) {
                    event(key);
                    while let Some(key) = self.decoder.more() {
                        event(key);
                    }
                }
            }
            RELATIVE if code < 2 => {
                let delta = value as i32;
                if code == 0 {
                    self.moved.0 += delta;
                } else {
                    self.moved.1 += delta;
                }
                self.changed = true;
            }
            ABSOLUTE if code < 2 => {
                // El eje va de 0 a 32767, como en el evento del sistema.
                let value = value.min(0x7FFF) as u16;
                if code == 0 {
                    self.at.0 = value;
                } else {
                    self.at.1 = value;
                }
                (self.absolute, self.changed) = (true, true);
            }
            SYNC if core::mem::take(&mut self.changed) => {
                let buttons = self.buttons;
                let limit = |v: i32| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
                let (dx, dy) = core::mem::take(&mut self.moved);
                event(if self.absolute {
                    let (x, y) = self.at;
                    Event::Pointer { x, y, buttons }
                } else {
                    Event::Mouse {
                        dx: limit(dx),
                        dy: limit(dy),
                        buttons,
                    }
                });
            }
            _ => {}
        }
    }

    pub fn open(bus: &mut impl Bus, found: pci::Device) -> Result<Self, &'static str> {
        let mut device = virtio::Device::open(bus, found, 0)?;
        let mut queue = device.queue(bus, 0)?;
        device.start();
        for slot in 0..SLOTS {
            let address = queue.buffer_address() + u64::from(slot) * u64::from(EVENT);
            queue.describe(slot, address, EVENT, DEVICE_WRITES);
            queue.publish(slot);
        }
        Ok(Self {
            queue,
            decoder: Decoder::default(),
            moved: (0, 0),
            at: (0, 0),
            buttons: 0,
            absolute: false,
            changed: false,
        })
    }

    /// Recoge lo que haya enviado.
    pub fn poll(&mut self, event: &mut impl FnMut(Event)) {
        // Como mucho una vuelta: un dispositivo locuaz no retiene al kernel.
        for _ in 0..4 * SLOTS {
            let Some((slot, _)) = self.queue.pop() else {
                break;
            };
            let address = self.queue.buffer_address() + u64::from(slot) * u64::from(EVENT);
            // SAFETY: hueco propio que el dispositivo acaba de devolver.
            let words = unsafe { core::ptr::read_volatile(address as *const [u16; 4]) };
            let value = u32::from(words[2]) | u32::from(words[3]) << 16;
            self.apply(words[0], words[1], value, event);
            self.queue.publish(slot);
        }
    }
}
