//! Adaptadores Ethernet USB de la clase estándar CDC-ECM. Cuelga del
//! controlador xHCI de `usb_input`, con una recepción siempre pedida.

use super::{CONFIGURE_ENDPOINT, CONTROLLERS, Controller, NORMAL, Ring, SHORT_PACKET, SUCCESS};
use super::{TRANSFER_EVENT, page, set, set64};
use crate::modules::Platform;
use crate::serial::Serial;
use core::fmt::Write;
use core::ptr::read_volatile;
use nano_kernel::net::{FRAME_MAX, Nic};

/// Búfer de recepción: de sobra para una trama.
const BUFFER: u32 = 2048;
/// Aviso al terminar, también si llega menos.
const TRANSFER: u32 = NORMAL << 10 | 1 << 5 | 1 << 2;

pub struct Adapter {
    slot: u32,
    mac: [u8; 6],
    /// Índice de contexto, anillo y búfer de cada sentido.
    input: (u32, Ring, u64),
    output: (u32, Ring, u64),
    packet: u32,
    /// Longitud de la trama que espera en el búfer de entrada.
    ready: Option<usize>,
}

/// Lo que hace falta de la configuración con interfaz ECM.
struct Layout {
    value: u8,
    mac_string: u8,
    data_interface: u8,
    alternate: u8,
    /// (índice de contexto, tamaño de paquete) de entrada y de salida.
    endpoints: [(u32, u32); 2],
}

fn byte(data: u64, at: usize) -> u8 {
    // SAFETY: `at < 4096`, dentro del marco de datos.
    unsafe { read_volatile((data + at as u64) as *const u8) }
}

fn parse(data: u64, total: usize) -> Option<Layout> {
    let (mut at, mut control, mut mac_string) = (0, false, None);
    let (mut data_interface, mut current) = (None, None);
    let mut endpoints = [None; 2];
    while at + 2 <= total && byte(data, at) >= 2 {
        match byte(data, at + 1) {
            4 => {
                let class = [byte(data, at + 5), byte(data, at + 6)];
                // Comunicaciones, modelo Ethernet; y la interfaz de datos.
                control = class == [2, 6];
                current = (class[0] == 0x0A).then(|| (byte(data, at + 2), byte(data, at + 3)));
                if data_interface.is_none() {
                    endpoints = [None; 2];
                }
            }
            0x24 if control && byte(data, at + 2) == 0x0F => mac_string = Some(byte(data, at + 3)),
            5 if current.is_some() && byte(data, at + 3) & 3 == 2 => {
                let address = byte(data, at + 2);
                let out = usize::from(address & 0x80 == 0);
                let dci = u32::from(address & 0xF) * 2 + 1 - out as u32;
                let packet = u16::from_le_bytes([byte(data, at + 4), byte(data, at + 5)]);
                endpoints[out] = Some((dci, u32::from(packet & 0x7FF)));
                if endpoints.iter().all(Option::is_some) {
                    data_interface = data_interface.or(current);
                }
            }
            _ => {}
        }
        at += usize::from(byte(data, at));
    }
    let (data_interface, alternate) = data_interface?;
    Some(Layout {
        value: byte(data, 5),
        mac_string: mac_string?,
        data_interface,
        alternate,
        endpoints: [endpoints[0]?, endpoints[1]?],
    })
}

impl Controller {
    /// Si el dispositivo ofrece CDC-ECM en alguna configuración, lo prepara.
    /// Las hay con la propia de Microsoft primero.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ethernet(
        &mut self,
        platform: &mut Platform,
        slot: u32,
        ring: &mut Ring,
        (input, data): (u64, u64),
        (slot_context, entries): (u64, u32),
        configurations: u8,
    ) -> Result<bool, &'static str> {
        let mut layout = None;
        for index in 0..configurations.min(4) {
            let request = [0x80, 6, index, 2];
            self.control(slot, ring, request, 0, data, 9)?;
            let total = u16::from_le_bytes([byte(data, 2), byte(data, 3)]).min(4096);
            self.control(slot, ring, request, 0, data, total)?;
            layout = parse(data, usize::from(total));
            if layout.is_some() {
                break;
            }
        }
        let Some(layout) = layout else {
            return Ok(false);
        };
        self.control(slot, ring, [0, 9, layout.value, 0], 0, 0, 0)?;

        // La MAC es una cadena de doce cifras hexadecimales en UTF-16.
        let string = [0x80, 6, layout.mac_string, 3];
        self.control(slot, ring, string, 0x0409, data, 26)?;
        let mut mac = [0; 6];
        for (index, value) in mac.iter_mut().enumerate() {
            let digit = |at: usize| {
                char::from(byte(data, 2 + at * 2))
                    .to_digit(16)
                    .ok_or("invalid USB network address")
            };
            *value = (digit(index * 2)? << 4 | digit(index * 2 + 1)?) as u8;
        }

        let size = self.context;
        let (mut flags, mut last) = (1, 1);
        let mut rings = [None, None];
        // Tipos de punto de acceso: 6 masivo de entrada, 2 de salida.
        for ((dci, packet), (kind, slot_ring)) in layout
            .endpoints
            .into_iter()
            .zip([6, 2].into_iter().zip(&mut rings))
        {
            let endpoint = Ring::new(platform)?;
            flags |= 1 << dci;
            last = last.max(dci);
            let context = input + u64::from(dci + 1) * size;
            set(context + 4, 3 << 1 | kind << 3 | packet << 16);
            set64(context + 8, endpoint.base | 1);
            set(context + 16, FRAME_MAX as u32);
            *slot_ring = Some((dci, endpoint, page(platform)?));
        }
        let [Some(receive), Some(send)] = rings else {
            return Err("no USB network endpoints");
        };
        set(input + 4, flags);
        set(slot_context, entries | last << 27);
        self.order(input, CONFIGURE_ENDPOINT << 10 | slot << 24)?;

        // Interfaz de datos activa y filtro: propio, difusión y multidifusión.
        let alternate = [1, 11, layout.alternate, 0];
        let interface = u16::from(layout.data_interface);
        self.control(slot, ring, alternate, interface, 0, 0)?;
        self.control(slot, ring, [0x21, 0x43, 0x0E, 0], 0, 0, 0)?;

        let mut adapter = Adapter {
            slot,
            mac,
            input: receive,
            output: send,
            packet: layout.endpoints[1].1.max(1),
            ready: None,
        };
        self.arm(&mut adapter);
        self.adapters.push(adapter);
        let _ = writeln!(Serial, "NANO usb.network");
        Ok(true)
    }

    fn arm(&self, adapter: &mut Adapter) {
        let (dci, ring, buffer) = &mut adapter.input;
        ring.push(*buffer, BUFFER, TRANSFER);
        self.registers
            .write32(self.doorbells + u64::from(adapter.slot) * 4, *dci);
    }

    /// Anota la llegada de una trama.
    pub(super) fn arrived(&mut self, slot: u32, dci: u32, code: u32, residual: u32) {
        let found = self
            .adapters
            .iter()
            .position(|a| a.slot == slot && a.input.0 == dci);
        let Some(index) = found else {
            return;
        };
        if code == SUCCESS || code == SHORT_PACKET {
            let length = BUFFER.saturating_sub(residual) as usize;
            self.adapters[index].ready = Some(length);
        }
    }
}

/// Uno de los adaptadores de un controlador.
pub struct Card {
    pub controller: usize,
    pub adapter: usize,
    pub mac: [u8; 6],
}

/// Los adaptadores encontrados, para entregarlos a la pila de red.
pub fn cards() -> impl Iterator<Item = Card> {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    let controllers = unsafe { &*CONTROLLERS.0.get() };
    controllers.iter().enumerate().flat_map(|(controller, c)| {
        c.adapters.iter().enumerate().map(move |(adapter, a)| Card {
            controller,
            adapter,
            mac: a.mac,
        })
    })
}

impl Nic for Card {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        // SAFETY: como en `cards`.
        let controller = &mut unsafe { &mut *CONTROLLERS.0.get() }[self.controller];
        controller.collect();
        let mut adapters = core::mem::take(&mut controller.adapters);
        let adapter = &mut adapters[self.adapter];
        let found = adapter.ready.take().map(|length| {
            let length = length.min(frame.len());
            // SAFETY: marco propio que el controlador acaba de devolver.
            let data = unsafe { core::slice::from_raw_parts(adapter.input.2 as *const u8, length) };
            frame[..length].copy_from_slice(data);
            controller.arm(adapter);
            length
        });
        controller.adapters = adapters;
        found.filter(|&length| length != 0)
    }

    fn send(&mut self, frame: &[u8]) {
        if frame.len() > FRAME_MAX {
            return;
        }
        // SAFETY: como en `cards`.
        let controller = &mut unsafe { &mut *CONTROLLERS.0.get() }[self.controller];
        let adapter = &mut controller.adapters[self.adapter];
        let slot = adapter.slot;
        let packet = adapter.packet as usize;
        let (dci, ring, buffer) = &mut adapter.output;
        // SAFETY: marco propio; el envío anterior ya terminó.
        let data = unsafe { core::slice::from_raw_parts_mut(*buffer as *mut u8, frame.len()) };
        data.copy_from_slice(frame);
        ring.push(*buffer, frame.len() as u32, TRANSFER);
        // Un múltiplo del paquete se cierra con uno vacío.
        let transfers = if frame.len().is_multiple_of(packet) {
            ring.push(*buffer, 0, TRANSFER);
            2
        } else {
            1
        };
        let dci = *dci;
        controller
            .registers
            .write32(controller.doorbells + u64::from(slot) * 4, dci);
        let mut done = 0;
        while done < transfers {
            let Ok(completion) = controller.wait(TRANSFER_EVENT) else {
                return;
            };
            done += u32::from(completion.slot == slot && completion.dci == dci);
        }
    }
}
