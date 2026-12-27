//! Red por USB: la clase estándar CDC-ECM y RNDIS, el de los móviles Android.
//! Cuelga del controlador xHCI de `usb_input`, con una recepción siempre
//! pedida.

use super::{CONFIGURE_ENDPOINT, CONTROLLERS, Controller, NORMAL, Ring, SHORT_PACKET, SUCCESS};
use super::{TRANSFER_EVENT, page, set, set64, settle};
use crate::modules::Platform;
use crate::serial::Serial;
use core::fmt::Write;
use core::ptr::read_volatile;
use nano_kernel::net::{FRAME_MAX, Nic};
use nano_kernel::rndis;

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
    /// Envuelve cada trama en su cabecera.
    rndis: bool,
    /// Bytes recibidos y por dónde se va leyendo.
    ready: Option<(usize, usize)>,
}

/// Cómo se habla con el adaptador.
#[derive(Clone, Copy)]
enum Protocol {
    /// La cadena del descriptor con la MAC.
    Ecm(u8),
    /// La interfaz por la que van los mensajes de control.
    Rndis(u8),
}

/// Lo que hace falta de una configuración de red.
struct Layout {
    value: u8,
    protocol: Protocol,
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
    let mut rndis_control = None;
    let (mut data_interface, mut current) = (None, None);
    let mut endpoints = [None; 2];
    while at + 2 <= total && byte(data, at) >= 2 {
        match byte(data, at + 1) {
            4 => {
                let class = [byte(data, at + 5), byte(data, at + 6), byte(data, at + 7)];
                // Comunicaciones, modelo Ethernet; y la interfaz de datos.
                control = class[..2] == [2, 6];
                // Las tres formas en que se anuncia RNDIS.
                if [[0xE0, 1, 3], [2, 2, 0xFF], [0xEF, 4, 1]].contains(&class) {
                    rndis_control = Some(byte(data, at + 2));
                }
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
        protocol: match mac_string {
            Some(string) => Protocol::Ecm(string),
            None => Protocol::Rndis(rndis_control?),
        },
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
        // Se prefiere la clase estándar; si no la hay, RNDIS.
        let mut layout = None;
        for index in 0..configurations.min(4) {
            let request = [0x80, 6, index, 2];
            self.control(slot, ring, request, 0, data, 9)?;
            let total = u16::from_le_bytes([byte(data, 2), byte(data, 3)]).min(4096);
            self.control(slot, ring, request, 0, data, total)?;
            match parse(data, usize::from(total)) {
                // La prueba de RNDIS descarta la estándar, que QEMU da a la vez.
                Some(found) if matches!(found.protocol, Protocol::Ecm(_)) => {
                    if !cfg!(feature = "selftest-rndis") {
                        layout = Some(found);
                        break;
                    }
                }
                found => layout = layout.or(found),
            }
        }
        let Some(layout) = layout else {
            return Ok(false);
        };
        self.control(slot, ring, [0, 9, layout.value, 0], 0, 0, 0)?;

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

        // Interfaz de datos activa.
        let alternate = [1, 11, layout.alternate, 0];
        let interface = u16::from(layout.data_interface);
        if layout.alternate != 0 {
            self.control(slot, ring, alternate, interface, 0, 0)?;
        }
        let (mac, rndis) = match layout.protocol {
            Protocol::Ecm(string) => {
                // Filtro: propio, difusión y multidifusión.
                self.control(slot, ring, [0x21, 0x43, 0x0E, 0], interface, 0, 0)?;
                (self.mac_string(slot, ring, data, string)?, false)
            }
            Protocol::Rndis(control) => (self.rndis(slot, ring, data, control)?, true),
        };
        let mut adapter = Adapter {
            slot,
            mac,
            input: receive,
            output: send,
            packet: layout.endpoints[1].1.max(1),
            rndis,
            ready: None,
        };
        self.arm(&mut adapter);
        self.adapters.push(adapter);
        let kind = if rndis { "rndis" } else { "ecm" };
        let _ = writeln!(Serial, "NANO usb.network={kind}");
        Ok(true)
    }

    /// La MAC de ECM: una cadena de doce cifras hexadecimales en UTF-16.
    fn mac_string(
        &mut self,
        slot: u32,
        ring: &mut Ring,
        data: u64,
        index: u8,
    ) -> Result<[u8; 6], &'static str> {
        self.control(slot, ring, [0x80, 6, index, 3], 0x0409, data, 26)?;
        let mut mac = [0; 6];
        for (index, value) in mac.iter_mut().enumerate() {
            let digit = |at: usize| {
                char::from(byte(data, 2 + at * 2))
                    .to_digit(16)
                    .ok_or("invalid USB network address")
            };
            *value = (digit(index * 2)? << 4 | digit(index * 2 + 1)?) as u8;
        }
        Ok(mac)
    }

    /// Envía un mensaje RNDIS y espera su respuesta, que queda en `data`.
    fn exchange(
        &mut self,
        slot: u32,
        ring: &mut Ring,
        data: u64,
        interface: u8,
        (kind, request, body): (u32, u32, &[u32]),
    ) -> Result<(), &'static str> {
        // SAFETY: marco propio; no hay ninguna transferencia en vuelo.
        let buffer = unsafe { core::slice::from_raw_parts_mut(data as *mut u8, 1024) };
        let length = rndis::control(buffer, kind, request, body) as u16;
        let interface = u16::from(interface);
        self.control(slot, ring, [0x21, 0x00, 0, 0], interface, data, length)?;
        // Se pregunta hasta que la respuesta esté lista.
        for _ in 0..50 {
            buffer.fill(0);
            self.control(slot, ring, [0xA1, 0x01, 0, 0], interface, data, 1024)?;
            if rndis::succeeded(buffer, kind, request) {
                return Ok(());
            }
            settle(self.tsc_khz, 10, || false);
        }
        Err("the RNDIS device does not answer")
    }

    /// Arranca RNDIS, pide la MAC y abre el filtro de recepción.
    fn rndis(
        &mut self,
        slot: u32,
        ring: &mut Ring,
        data: u64,
        interface: u8,
    ) -> Result<[u8; 6], &'static str> {
        // Versión 1.0 y el mayor mensaje que se admite.
        let start = (rndis::INITIALIZE, 1, &[1, 0, BUFFER][..]);
        self.exchange(slot, ring, data, interface, start)?;
        // El mensaje debe reservar el sitio de la respuesta.
        let query = (rndis::QUERY, 2, &[rndis::ADDRESS, 6, 20, 0, 0, 0][..]);
        self.exchange(slot, ring, data, interface, query)?;
        // SAFETY: como en `exchange`.
        let reply = unsafe { core::slice::from_raw_parts(data as *const u8, 1024) };
        let mac = rndis::answer(reply)
            .and_then(|found| found.first_chunk().copied())
            .ok_or("invalid USB network address")?;
        // Propio, toda la multidifusión y difusión.
        let filter = (rndis::SET, 3, &[rndis::PACKET_FILTER, 4, 20, 0, 0x0D][..]);
        self.exchange(slot, ring, data, interface, filter)?;
        Ok(mac)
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
            self.adapters[index].ready = Some((length, 0));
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
        let found = adapter.ready.take().and_then(|(length, at)| {
            // SAFETY: marco propio que el controlador acaba de devolver.
            let data = unsafe { core::slice::from_raw_parts(adapter.input.2 as *const u8, length) };
            // Un mensaje RNDIS puede traer varias tramas seguidas.
            let (start, size, next) = if adapter.rndis {
                match rndis::packet(&data[at..]) {
                    Some((start, size, total)) => (at + start, size, at + total),
                    None => (0, 0, length),
                }
            } else {
                (0, length, length)
            };
            let size = size.min(frame.len());
            frame[..size].copy_from_slice(&data[start..start + size]);
            if next + rndis::HEADER <= length {
                adapter.ready = Some((length, next));
            } else {
                controller.arm(adapter);
            }
            (size != 0).then_some(size)
        });
        controller.adapters = adapters;
        found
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
        let head = if adapter.rndis { rndis::HEADER } else { 0 };
        let length = head + frame.len();
        // SAFETY: marco propio; el envío anterior ya terminó.
        let data = unsafe { core::slice::from_raw_parts_mut(*buffer as *mut u8, length) };
        if adapter.rndis {
            rndis::header(data, frame.len());
        }
        data[head..].copy_from_slice(frame);
        ring.push(*buffer, length as u32, TRANSFER);
        // Un múltiplo del paquete se cierra con uno vacío.
        let transfers = if length.is_multiple_of(packet) {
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
