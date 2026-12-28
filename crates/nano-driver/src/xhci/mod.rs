//! Controlador xHCI, por sondeo y común a las tres arquitecturas: teclados y ratones con el protocolo de arranque
//! HID, y las transferencias de los discos USB, cuyo controlador viene del
//! repositorio. Solo lo conectado al encender y directamente a un puerto: no hay
//! concentradores ni conexión en caliente.

use crate::card::{Registers, settle};
use crate::virtio::Bus;
use crate::virtio::sleep_ms;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering, fence};
use nano_abi::input::Event;
use nano_kernel::hidkbd::Keys;
use nano_kernel::input::Hid;
use nano_kernel::net::Nic;
use nano_kernel::pci;
use nano_kernel::tablet::Tablet;

/// Estado que solo toca un procesador, sin interrumpirse a sí mismo.
struct Exclusive<T>(UnsafeCell<T>);

// SAFETY: el kernel tiene un solo procesador y no sondea desde dos sitios.
unsafe impl<T> Sync for Exclusive<T> {}

/// Por dónde escribe la plataforma lo que se ve en el USB.
static PRINT: AtomicUsize = AtomicUsize::new(0);

pub fn on_print(print: fn(&str)) {
    PRINT.store(print as usize, Ordering::Relaxed);
}

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let print = PRINT.load(Ordering::Relaxed);
        if print != 0 {
            // SAFETY: solo `on_print` escribe aquí, y escribe un `fn(&str)`.
            let print = unsafe { core::mem::transmute::<usize, fn(&str)>(print) };
            print(text);
        }
        Ok(())
    }
}

/// Las tarjetas de red encontradas en el USB.
pub fn cards() -> Vec<alloc::boxed::Box<dyn Nic>> {
    net::cards()
        .map(|card| alloc::boxed::Box::new(card) as alloc::boxed::Box<dyn Nic>)
        .collect()
}

static NOTES: Exclusive<Vec<String>> = Exclusive(UnsafeCell::new(Vec::new()));

/// Lo que se ha visto en el USB, para repetirlo cuando ya no quepa en pantalla.
pub fn notes() -> &'static [String] {
    // SAFETY: un solo procesador; se lee cuando ya no se enumera.
    unsafe { &*NOTES.0.get() }
}

fn remember(line: String) {
    let _ = writeln!(Serial, "{line}");
    // SAFETY: como en `notes`.
    let notes = unsafe { &mut *NOTES.0.get() };
    if notes.len() < 24 {
        notes.push(line);
    }
}

macro_rules! note {
    ($($args:tt)*) => {
        remember(alloc::format!($($args)*))
    };
}

/// Toma el controlador `device` y enumera lo que tenga conectado.
pub fn start(platform: &mut impl Bus, device: pci::Device) -> Result<(), &'static str> {
    let controller = open(platform, device)
        .inspect_err(|reason| note!("NANO usb.controller=failed {reason}"))?;
    note!(
        "NANO usb.controller={:04x}:{:04x}",
        device.vendor,
        device.id
    );
    // SAFETY: un solo procesador y nadie sondea durante el arranque.
    unsafe { &mut *CONTROLLERS.0.get() }.push(controller);
    Ok(())
}
// Los submódulos usan `note!`.
mod bluetooth;
mod net;

// Registros operativos.
const COMMAND: u64 = 0x00;
const STATUS: u64 = 0x04;
/// En `STATUS`: hay eventos sin atender.
const EVENT_PENDING: u32 = 1 << 3;
const COMMAND_RING: u64 = 0x18;
const CONTEXTS: u64 = 0x30;
const CONFIG: u64 = 0x38;
const PORTS: u64 = 0x400;

const CONNECTED: u32 = 1;
const ENABLED: u32 = 1 << 1;
const RESET: u32 = 1 << 4;
const POWER: u32 = 1 << 9;
const RESET_CHANGE: u32 = 1 << 21;
/// Bits que actúan al escribir un uno: hay que escribirlos a cero.
const ACTIONS: u32 = ENABLED | 0x7F << 17 | 1 << 16;

// Tipos de TRB.
const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS_STAGE: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_EVENT: u32 = 33;

const TRBS: usize = 256;
const SUCCESS: u32 = 1;
const SHORT_PACKET: u32 = 13;

static CONTROLLERS: Exclusive<Vec<Controller>> = Exclusive(UnsafeCell::new(Vec::new()));

/// El estado es un marco con la dirección de los registros operativos y la del
/// interruptor 0.
extern "C" fn interrupt(state: u64) -> bool {
    // SAFETY: `interrupts` rellenó el marco con registros ya mapeados.
    unsafe {
        let [operational, interrupter] = (state as *const [u64; 2]).read_volatile();
        let status = (operational + STATUS) as *mut u32;
        let ours = status.read_volatile() & EVENT_PENDING != 0;
        if ours {
            // Los dos se borran escribiendo un uno; se deja activado.
            status.write_volatile(EVENT_PENDING);
            (interrupter as *mut u32).write_volatile(3);
        }
        ours
    }
}

/// Hace que el último controlador arrancado se espere dormido, si el kernel
/// puede encaminar su aviso. `state` es un marco libre.
pub fn interrupts(
    state: u64,
    register: impl FnOnce(u64, crate::irq::Handler) -> bool,
    sleep: extern "C" fn(),
) {
    // SAFETY: un solo procesador y nadie sondea durante el arranque.
    let controllers = unsafe { &mut *CONTROLLERS.0.get() };
    let Some(controller) = controllers.last_mut() else {
        return;
    };
    // `operational` y `runtime` son posiciones dentro de los registros.
    let interrupter = controller.runtime + 0x20;
    let at = |register| controller.registers.address(register);
    let addresses = [at(controller.operational), at(interrupter)];
    // SAFETY: marco recién reservado.
    unsafe { (state as *mut [u64; 2]).write_volatile(addresses) };
    if register(state, interrupt) {
        controller.registers.write32(interrupter, 3);
        // Bit 2: el controlador puede interrumpir.
        controller.write(COMMAND, controller.read(COMMAND) | 1 << 2);
        controller.sleep = Some(sleep);
    }
}

/// Interfaces de almacenamiento (solo datos masivos) encontradas.
pub fn storage() -> usize {
    // SAFETY: como en `poll`.
    let controllers = unsafe { &*CONTROLLERS.0.get() };
    controllers.iter().map(|c| c.disks.len()).sum()
}

/// Mueve `length` bytes del disco `handle`; `address` es física, dentro de una
/// sola página.
pub extern "C" fn bulk(handle: u8, input: bool, address: u64, length: u32) -> bool {
    let mut index = usize::from(handle);
    // SAFETY: como en `poll`.
    for controller in unsafe { &mut *CONTROLLERS.0.get() } {
        if index < controller.disks.len() {
            return controller.bulk(index, input, address, length).is_some();
        }
        index -= controller.disks.len();
    }
    false
}

/// Recoge lo que hayan enviado los teclados y ratones.
pub fn poll(mut event: impl FnMut(Event)) {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    for controller in unsafe { &mut *CONTROLLERS.0.get() } {
        controller.collect();
        controller.serve_radios();
        controller.pending.drain(..).for_each(&mut event);
    }
}

fn page(platform: &mut impl Bus) -> Result<u64, &'static str> {
    let frame = platform.page().ok_or("out of memory for USB")?;
    // SAFETY: marco libre recién reservado y mapeado en identidad.
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, 4096) };
    Ok(frame)
}

fn set(at: u64, value: u32) {
    // SAFETY: dentro de un marco propio del controlador USB.
    unsafe { write_volatile(at as *mut u32, value) }
}

fn set64(at: u64, value: u64) {
    set(at, value as u32);
    set(at + 4, (value >> 32) as u32);
}

fn get(at: u64) -> u32 {
    // SAFETY: como en `set`.
    unsafe { read_volatile(at as *const u32) }
}

/// Anillo en el que produce el kernel; el último TRB enlaza con el primero.
struct Ring {
    base: u64,
    next: usize,
    cycle: u32,
}

impl Ring {
    /// Marcador mientras el anillo real está prestado.
    fn empty() -> Self {
        Self {
            base: 0,
            next: 0,
            cycle: 0,
        }
    }

    fn new(platform: &mut impl Bus) -> Result<Self, &'static str> {
        let base = page(platform)?;
        set64(base + (TRBS as u64 - 1) * 16, base);
        Ok(Self {
            base,
            next: 0,
            cycle: 1,
        })
    }

    fn push(&mut self, parameter: u64, status: u32, control: u32) {
        let at = self.base + self.next as u64 * 16;
        set64(at, parameter);
        set(at + 8, status);
        fence(Ordering::SeqCst);
        set(at + 12, control | self.cycle);
        self.next += 1;
        if self.next == TRBS - 1 {
            // Enlace: volver al principio y cambiar de ciclo.
            set(
                self.base + self.next as u64 * 16 + 12,
                LINK << 10 | 2 | self.cycle,
            );
            (self.next, self.cycle) = (0, self.cycle ^ 1);
        }
        fence(Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Protocol {
    Keyboard,
    Mouse,
    /// Puntero absoluto, descrito por su descriptor de informe.
    Tablet,
}

/// El punto de acceso de interrupción de una interfaz HID.
struct Endpoint {
    slot: u32,
    /// Índice de contexto del punto de acceso.
    dci: u32,
    ring: Ring,
    buffer: u64,
    packet: u16,
    interval: u8,
    interface: u8,
    protocol: Protocol,
    hid: Hid,
    /// Bytes del descriptor de informe y lo que dice.
    described: u16,
    tablet: Option<Tablet>,
    /// Teclado que no usa el protocolo de arranque.
    keys: Option<Keys>,
}

/// Los dos puntos de transferencia masiva de un disco.
struct Storage {
    slot: u32,
    /// Índice de contexto y anillo de entrada y de salida.
    input: (u32, Ring),
    output: (u32, Ring),
}

struct Controller {
    disks: Vec<Storage>,
    adapters: Vec<net::Adapter>,
    radios: Vec<bluetooth::Adapter>,
    registers: Registers,
    operational: u64,
    runtime: u64,
    doorbells: u64,
    /// Bytes de cada contexto.
    context: u64,
    contexts: u64,
    command: Ring,
    events: u64,
    next_event: usize,
    cycle: u32,
    endpoints: Vec<Endpoint>,
    pending: VecDeque<Event>,
    tsc_khz: u64,
    sleep: Option<extern "C" fn()>,
}

/// Dónde cuelga un dispositivo.
#[derive(Clone, Copy)]
struct Place {
    /// Puerto raíz, desde cero.
    port: u32,
    /// Cuatro bits de puerto por cada concentrador atravesado.
    route: u32,
    depth: u32,
    speed: u32,
    /// Traductor de un concentrador rápido: ranura y puerto.
    tt: u32,
}

/// Concentrador ya configurado.
struct Hub {
    slot: u32,
    ring: Ring,
    input: u64,
    data: u64,
}

struct Completion {
    kind: u32,
    code: u32,
    slot: u32,
    dci: u32,
}

impl Controller {
    fn read(&self, register: u64) -> u32 {
        self.registers.read32(self.operational + register)
    }

    fn write(&self, register: u64, value: u32) {
        self.registers.write32(self.operational + register, value);
    }

    fn event(&mut self) -> Option<Completion> {
        let at = self.events + self.next_event as u64 * 16;
        let control = get(at + 12);
        if control & 1 != self.cycle {
            return None;
        }
        fence(Ordering::SeqCst);
        let completion = Completion {
            kind: control >> 10 & 0x3F,
            code: get(at + 8) >> 24,
            slot: control >> 24,
            dci: control >> 16 & 0x1F,
        };
        let residual = get(at + 8) & 0xFF_FFFF;
        self.next_event += 1;
        if self.next_event == TRBS {
            (self.next_event, self.cycle) = (0, self.cycle ^ 1);
        }
        let dequeue = self.events + self.next_event as u64 * 16;
        self.registers
            .write64(self.runtime + 0x38, dequeue | 1 << 3);
        if completion.kind == TRANSFER_EVENT {
            self.report(&completion, residual);
            self.arrived(completion.slot, completion.dci, completion.code, residual);
        }
        Some(completion)
    }

    /// Si el evento es de un teclado o ratón, lo traduce y vuelve a pedir.
    fn report(&mut self, completion: &Completion, residual: u32) {
        // Lo recibido por un adaptador no es un informe HID.
        let good = completion.code == SUCCESS || completion.code == SHORT_PACKET;
        if good && self.radio_data(completion.slot, completion.dci, residual) {
            return;
        }
        let found = self
            .endpoints
            .iter_mut()
            .find(|e| e.slot == completion.slot && e.dci == completion.dci);
        let Some(endpoint) = found else {
            return;
        };
        if completion.code != SUCCESS && completion.code != SHORT_PACKET {
            return;
        }
        let length = u32::from(endpoint.packet).saturating_sub(residual) as usize;
        // SAFETY: marco propio que el controlador acaba de devolver.
        let report =
            unsafe { core::slice::from_raw_parts(endpoint.buffer as *const u8, length.min(64)) };
        let pending = &mut self.pending;
        let mut push = |event| {
            if pending.len() < 64 {
                pending.push_back(event);
            }
        };
        match endpoint.protocol {
            Protocol::Keyboard => endpoint.hid.keyboard(report, push),
            Protocol::Mouse => {
                if let Some(event) = Hid::mouse(report) {
                    push(event);
                }
            }
            Protocol::Tablet => {
                if let Some(event) = endpoint.tablet.and_then(|t| t.event(report)) {
                    push(event);
                }
                if let Some(boot) = endpoint.keys.as_ref().and_then(|k| k.boot(report)) {
                    endpoint.hid.keyboard(&boot, &mut push);
                }
            }
        }
        let packet = u32::from(endpoint.packet);
        // Aviso al terminar, también si llega menos.
        endpoint
            .ring
            .push(endpoint.buffer, packet, NORMAL << 10 | 1 << 5 | 1 << 2);
        self.registers
            .write32(self.doorbells + u64::from(endpoint.slot) * 4, endpoint.dci);
    }

    fn collect(&mut self) {
        for _ in 0..TRBS {
            if self.event().is_none() {
                break;
            }
        }
    }

    fn bulk(&mut self, index: usize, input: bool, address: u64, length: u32) -> Option<()> {
        let disk = &mut self.disks[index];
        let slot = disk.slot;
        let (dci, ring) = if input {
            &mut disk.input
        } else {
            &mut disk.output
        };
        let dci = *dci;
        ring.push(address, length, NORMAL << 10 | 1 << 5 | 1 << 2);
        self.registers
            .write32(self.doorbells + u64::from(slot) * 4, dci);
        loop {
            // Un disco que arranca puede tardar segundos.
            let done = self.wait_for(TRANSFER_EVENT, 10_000).ok()?;
            if done.slot == slot && done.dci == dci {
                return (done.code == SUCCESS).then_some(());
            }
        }
    }

    fn wait(&mut self, kind: u32) -> Result<Completion, &'static str> {
        self.wait_for(kind, 500)
    }

    fn wait_for(&mut self, kind: u32, ms: u64) -> Result<Completion, &'static str> {
        let mut found = None;
        let tsc_khz = self.tsc_khz;
        // Si vence, `found` sigue vacío.
        let _ = sleep_ms(self.sleep, tsc_khz, ms, || {
            found = self.event().filter(|e| e.kind == kind);
            found.is_some()
        });
        found.ok_or("the USB controller does not respond")
    }

    fn order(&mut self, parameter: u64, control: u32) -> Result<u32, &'static str> {
        self.command.push(parameter, 0, control);
        self.registers.write32(self.doorbells, 0);
        let done = self.wait(COMMAND_EVENT)?;
        if done.code != SUCCESS {
            // Qué orden (9 ranura, 11 dirección, 12 puntos, 13 contexto) y el
            // código de la especificación xHCI.
            note!(
                "NANO usb.command={} code={}",
                control >> 10 & 0x3F,
                done.code
            );
        }
        (done.code == SUCCESS)
            .then_some(done.slot)
            .ok_or("orden USB rechazada")
    }

    /// Transferencia de control por el punto de acceso 0; si `length` no es
    /// cero, los datos llegan a `buffer`.
    fn control(
        &mut self,
        slot: u32,
        ring: &mut Ring,
        request: [u8; 4],
        index: u16,
        buffer: u64,
        length: u16,
    ) -> Result<(), &'static str> {
        let [kind, code, low, high] = request;
        let setup = u64::from(u32::from_le_bytes([kind, code, low, high]))
            | u64::from(index) << 32
            | u64::from(length) << 48;
        let input = kind & 0x80 != 0;
        let direction = match (length, input) {
            (0, _) => 0,
            (_, true) => 3,
            (_, false) => 2,
        };
        ring.push(setup, 8, SETUP << 10 | 1 << 6 | direction << 16);
        if length != 0 {
            let way = u32::from(input) << 16;
            ring.push(buffer, u32::from(length), DATA << 10 | way);
        }
        // El estado viaja en sentido contrario a los datos.
        let back = u32::from(length == 0 || !input) << 16;
        ring.push(0, 0, STATUS_STAGE << 10 | 1 << 5 | back);
        self.registers
            .write32(self.doorbells + u64::from(slot) * 4, 1);
        loop {
            let done = self.wait(TRANSFER_EVENT)?;
            if done.slot == slot && done.dci == 1 {
                return (done.code == SUCCESS || done.code == SHORT_PACKET)
                    .then_some(())
                    .ok_or("transferencia USB fallida");
            }
        }
    }

    /// Reinicia el puerto y devuelve la velocidad de lo que hay conectado.
    fn reset(&self, port: u32) -> Option<u32> {
        let register = PORTS + u64::from(port) * 0x10;
        let state = self.read(register);
        if state & CONNECTED == 0 {
            return None;
        }
        self.write(register, state & !ACTIONS | RESET);
        settle(self.tsc_khz, 500, || {
            self.read(register) & RESET_CHANGE != 0
        });
        self.write(register, self.read(register) & !ACTIONS | RESET_CHANGE);
        settle(self.tsc_khz, 100, || self.read(register) & ENABLED != 0);
        let state = self.read(register);
        (state & ENABLED != 0).then_some(state >> 10 & 0xF)
    }

    /// Enciende los puertos de un concentrador y atiende lo que cuelgue.
    fn hub(
        &mut self,
        platform: &mut impl Bus,
        mut hub: Hub,
        place: Place,
    ) -> Result<(), &'static str> {
        /// Peticiones de puerto y sus características.
        const SET: u8 = 3;
        const CLEAR: u8 = 1;
        const POWER_PORT: u8 = 8;
        const RESET_PORT: u8 = 4;
        const RESET_DONE: u8 = 20;
        let tsc_khz = self.tsc_khz;
        let Hub {
            slot, input, data, ..
        } = hub;
        let byte = |at: u64| {
            // SAFETY: `at < 4096`, dentro del marco de datos.
            unsafe { read_volatile((data + at) as *const u8) }
        };
        let superspeed = place.speed >= 4;
        let descriptor = [0xA0, 6, 0, if superspeed { 0x2A } else { 0x29 }];
        self.control(slot, &mut hub.ring, descriptor, 0, data, 8)?;
        // Un nibble de ruta por nivel: no caben más de 15 puertos.
        let ports = u32::from(byte(2)).min(15);
        let power_ms = u64::from(byte(5)) * 2;

        // El controlador necesita saber que la ranura es un concentrador.
        let slot_context = input + self.context;
        set(input + 4, 1);
        set(slot_context, get(slot_context) | 1 << 26);
        set(slot_context + 4, get(slot_context + 4) | ports << 24);
        self.order(input, CONFIGURE_ENDPOINT << 10 | slot << 24)?;
        if superspeed {
            let depth = [0x20, 12, place.depth as u8, 0];
            self.control(slot, &mut hub.ring, depth, 0, 0, 0)?;
        }
        note!("NANO usb.hub ports={ports} port={}", place.port + 1);

        let request = |code, feature| [0x23, code, feature, 0];
        for port in 1..=ports {
            let power = request(SET, POWER_PORT);
            self.control(slot, &mut hub.ring, power, port as u16, 0, 0)?;
        }
        settle(tsc_khz, power_ms + 200, || false);
        for port in 1..=ports {
            let index = port as u16;
            let status = [0xA3, 0, 0, 0];
            self.control(slot, &mut hub.ring, status, index, data, 4)?;
            if byte(0) & 1 == 0 {
                continue;
            }
            self.control(slot, &mut hub.ring, request(SET, RESET_PORT), index, 0, 0)?;
            let mut state = 0;
            for _ in 0..50 {
                settle(tsc_khz, 10, || false);
                self.control(slot, &mut hub.ring, status, index, data, 4)?;
                state = u32::from_le_bytes([byte(0), byte(1), byte(2), byte(3)]);
                if state & 1 << RESET_DONE != 0 {
                    break;
                }
            }
            let done = request(CLEAR, RESET_DONE);
            self.control(slot, &mut hub.ring, done, index, 0, 0)?;
            // Habilitado; si no, ahí no hay nada que se pueda usar.
            if state & 2 == 0 {
                continue;
            }
            settle(tsc_khz, 10, || false);
            let speed = match state {
                _ if superspeed => place.speed,
                _ if state & 1 << 9 != 0 => 2,
                _ if state & 1 << 10 != 0 => 3,
                _ => 1,
            };
            let child = Place {
                port: place.port,
                route: place.route | port << (4 * place.depth),
                depth: place.depth + 1,
                speed,
                tt: if speed < 3 && place.speed == 3 {
                    slot | port << 8
                } else {
                    place.tt
                },
            };
            // Uno que falle no impide usar los demás.
            if let Err(reason) = self.attach(platform, child) {
                note!("NANO usb.failed port={}.{port} {reason}", place.port + 1);
            }
        }
        Ok(())
    }

    /// Da dirección a un dispositivo y prepara sus teclados, ratones o disco;
    /// si es un concentrador, sigue por sus puertos.
    fn attach(&mut self, platform: &mut impl Bus, place: Place) -> Result<(), &'static str> {
        let Place { port, speed, .. } = place;
        note!(
            "NANO usb.attach port={} depth={} speed={speed}",
            port + 1,
            place.depth
        );
        let slot = self.order(0, ENABLE_SLOT << 10)?;
        let device = page(platform)?;
        set64(self.contexts + u64::from(slot) * 8, device);
        let input = page(platform)?;
        let size = self.context;
        let (slot_context, first) = (input + size, input + 2 * size);
        let mut ring = Ring::new(platform)?;
        // Velocidades: 1 completa, 2 baja, 3 alta, 4 o más super.
        let mut packet = match speed {
            1 | 2 => 8,
            3 => 64,
            _ => 512,
        };
        let entries = |last: u32| place.route | speed << 20 | last << 27;
        let endpoint0 = |packet: u32| 3 << 1 | 4 << 3 | packet << 16;
        set(input + 4, 0b11);
        set(slot_context, entries(1));
        set(slot_context + 4, (port + 1) << 16);
        set(slot_context + 8, place.tt);
        set(first + 4, endpoint0(packet));
        set64(first + 8, ring.base | 1);
        set(first + 16, 8);
        self.order(input, ADDRESS_DEVICE << 10 | slot << 24)?;

        let data = page(platform)?;
        let byte = |at: u64| {
            // SAFETY: `at < 4096`, dentro del marco de datos.
            unsafe { read_volatile((data + at) as *const u8) }
        };
        let device_descriptor = [0x80, 6, 0, 1];
        self.control(slot, &mut ring, device_descriptor, 0, data, 8)?;
        let class = byte(4);
        let kind = [byte(5), byte(6)];
        // A velocidad completa, el tamaño real se sabe al leerlo.
        if speed == 1 && u32::from(byte(7)) != packet {
            packet = u32::from(byte(7));
            set(input + 4, 0b10);
            set(first + 4, endpoint0(packet));
            self.order(input, EVALUATE_CONTEXT << 10 | slot << 24)?;
        }
        // Los adaptadores de red pueden tener la suya en otra configuración.
        if class != 9 {
            self.control(slot, &mut ring, device_descriptor, 0, data, 18)?;
            let configurations = byte(17);
            note!(
                "NANO usb.device={:02x}{:02x}:{:02x}{:02x} speed={speed} port={}",
                byte(9),
                byte(8),
                byte(11),
                byte(10),
                port + 1
            );
            let slot_entries = (slot_context, place.route | speed << 20);
            let shared = (input, data);
            if self.ethernet(
                platform,
                slot,
                &mut ring,
                shared,
                slot_entries,
                configurations,
            )? {
                return Ok(());
            }
        }
        let configuration = [0x80, 6, 0, 2];
        self.control(slot, &mut ring, configuration, 0, data, 9)?;
        let total = u16::from_le_bytes([byte(2), byte(3)]).min(4096);
        self.control(slot, &mut ring, configuration, 0, data, total)?;

        // Controlador inalámbrico, radiofrecuencia, Bluetooth.
        if class == 0xE0 && kind == [1, 1] {
            let mut ends: [Option<(u32, u32, u32)>; 3] = [None; 3];
            let mut at = 0;
            while at + 7 <= u64::from(total) && byte(at) >= 2 {
                if byte(at + 1) == 5 {
                    let address = byte(at + 2);
                    let into = address & 0x80 != 0;
                    // Tipos de contexto: 7 interrupción, 6 y 2 masivos.
                    let found = match (byte(at + 3) & 3, into) {
                        (3, true) => Some((0, 7)),
                        (2, true) => Some((1, 6)),
                        (2, false) => Some((2, 2)),
                        _ => None,
                    };
                    if let Some((index, context)) = found
                        && ends[index].is_none()
                    {
                        let dci = u32::from(address & 0xF) * 2 + u32::from(into);
                        let packet = u16::from_le_bytes([byte(at + 4), byte(at + 5)]) & 0x7FF;
                        ends[index] = Some((dci, u32::from(packet), context));
                    }
                }
                at += u64::from(byte(at));
            }
            if let [Some(events), Some(bulk_in), Some(bulk_out)] = ends {
                return self.bluetooth(
                    platform,
                    slot,
                    ring,
                    (input, data),
                    (slot_context, place.route | speed << 20),
                    [events, bulk_in, bulk_out],
                    byte(5),
                );
            }
        }
        // Cinco niveles de concentradores, como admite la ruta.
        if class == 9 && place.depth < 5 {
            self.control(slot, &mut ring, [0, 9, byte(5), 0], 0, 0, 0)?;
            let hub = Hub {
                slot,
                ring,
                input,
                data,
            };
            return self.hub(platform, hub, place);
        }

        // Interfaces HID de arranque y sus puntos de interrupción.
        let mut found: Vec<Endpoint> = Vec::new();
        let (mut at, mut interface) = (0, None);
        let mut described = 0;
        // Disco: puntos masivos (contexto, paquete, ráfaga) de entrada y salida.
        let mut bulk: [Option<(u32, u32, u32)>; 2] = [None, None];
        let (mut in_storage, mut last_bulk) = (false, None);
        while at + 2 <= u64::from(total) && byte(at) >= 2 {
            match byte(at + 1) {
                4 => {
                    note!(
                        "NANO usb.interface={}.{}.{}",
                        byte(at + 5),
                        byte(at + 6),
                        byte(at + 7)
                    );
                    let protocol = match [byte(at + 5), byte(at + 6), byte(at + 7)] {
                        [3, 1, 1] => Some(Protocol::Keyboard),
                        [3, 1, 2] => Some(Protocol::Mouse),
                        // Puntero absoluto o teclado: lo dice su descriptor.
                        [3, _, _] => Some(Protocol::Tablet),
                        _ => None,
                    };
                    interface = protocol.map(|p| (byte(at + 2), p));
                    // SCSI sobre transporte de solo datos masivos.
                    in_storage = [byte(at + 5), byte(at + 6), byte(at + 7)] == [8, 6, 0x50]
                        && bulk.iter().any(Option::is_none);
                    last_bulk = None;
                }
                5 if in_storage && byte(at + 3) & 3 == 2 => {
                    let out = usize::from(byte(at + 2) & 0x80 == 0);
                    let dci = u32::from(byte(at + 2) & 0xF) * 2 + 1 - out as u32;
                    let packet = u16::from_le_bytes([byte(at + 4), byte(at + 5)]) & 0x7FF;
                    bulk[out] = Some((dci, u32::from(packet), 0));
                    last_bulk = Some(out);
                }
                // Descriptor HID: longitud del de informe.
                0x21 if interface.is_some() => {
                    described = u16::from_le_bytes([byte(at + 7), byte(at + 8)]);
                }
                // Acompañante de SuperSpeed: tamaño de ráfaga.
                0x30 => {
                    if let Some(Some(end)) = last_bulk.take().map(|i: usize| &mut bulk[i]) {
                        end.2 = u32::from(byte(at + 2));
                    }
                }
                5 if byte(at + 2) & 0x80 != 0 && byte(at + 3) & 3 == 3 => {
                    if let Some((number, protocol)) = interface.take() {
                        found.push(Endpoint {
                            slot,
                            dci: u32::from(byte(at + 2) & 0xF) * 2 + 1,
                            ring: Ring::new(platform)?,
                            buffer: page(platform)?,
                            packet: u16::from_le_bytes([byte(at + 4), byte(at + 5)]) & 0x7FF,
                            interval: byte(at + 6),
                            interface: number,
                            protocol,
                            hid: Hid::default(),
                            described,
                            tablet: None,
                            keys: None,
                        });
                    }
                }
                _ => {}
            }
            at += u64::from(byte(at));
        }
        let disk = match bulk {
            [Some(input), Some(output)] => Some((input, output)),
            _ => None,
        };
        if found.is_empty() && disk.is_none() {
            return Ok(());
        }
        self.control(slot, &mut ring, [0, 9, byte(5), 0], 0, 0, 0)?;

        let mut flags = 1;
        let mut last = 1;
        for endpoint in &found {
            flags |= 1 << endpoint.dci;
            last = last.max(endpoint.dci);
            let context = input + u64::from(endpoint.dci + 1) * size;
            // El intervalo se expresa como potencia de dos de 125 µs.
            let interval = if speed >= 3 {
                u32::from(endpoint.interval.clamp(1, 16)) - 1
            } else {
                (u32::from(endpoint.interval.max(1)) * 8)
                    .ilog2()
                    .clamp(3, 10)
            };
            let packet = u32::from(endpoint.packet);
            set(context, interval << 16);
            set(context + 4, 3 << 1 | 7 << 3 | packet << 16);
            set64(context + 8, endpoint.ring.base | 1);
            set(context + 16, packet | packet << 16);
        }
        let mut storage = None;
        if let Some((receive, send)) = disk {
            // Tipos de punto de acceso: 6 masivo de entrada, 2 de salida.
            let mut endpoint = |(dci, packet, burst): (u32, u32, u32), kind: u32| {
                let ring = Ring::new(platform)?;
                flags |= 1 << dci;
                last = last.max(dci);
                let context = input + u64::from(dci + 1) * size;
                set(context + 4, 3 << 1 | kind << 3 | burst << 8 | packet << 16);
                set64(context + 8, ring.base | 1);
                set(context + 16, 3072);
                Ok::<_, &'static str>((dci, ring))
            };
            storage = Some(Storage {
                slot,
                input: endpoint(receive, 6)?,
                output: endpoint(send, 2)?,
            });
        }
        set(input + 4, flags);
        set(slot_context, entries(last));
        self.order(input, CONFIGURE_ENDPOINT << 10 | slot << 24)?;

        // Los de arranque primero: un descriptor que falle no los deja sin usar.
        found.sort_by_key(|e| matches!(e.protocol, Protocol::Tablet));
        for mut endpoint in found {
            let interface = u16::from(endpoint.interface);
            if endpoint.protocol == Protocol::Tablet {
                let length = endpoint.described.min(4096);
                let request = [0x81, 6, 0, 0x22];
                self.control(slot, &mut ring, request, interface, data, length)?;
                // SAFETY: `length <= 4096`, dentro del marco de datos.
                let report =
                    unsafe { core::slice::from_raw_parts(data as *const u8, usize::from(length)) };
                endpoint.tablet = Tablet::parse(report);
                if endpoint.tablet.is_none() {
                    endpoint.keys = Keys::parse(report);
                    if endpoint.keys.is_none() {
                        continue;
                    }
                }
            } else {
                // Protocolo de arranque: informes de forma conocida.
                let boot = [0x21, 0x0B, 0, 0];
                self.control(slot, &mut ring, boot, interface, 0, 0)?;
            }
            let kind = match endpoint.protocol {
                Protocol::Keyboard => "keyboard",
                Protocol::Mouse => "mouse",
                Protocol::Tablet if endpoint.keys.is_some() => "keyboard",
                Protocol::Tablet => "tablet",
            };
            note!("NANO usb.hid={kind} port={}", port + 1);
            let packet = u32::from(endpoint.packet);
            endpoint
                .ring
                .push(endpoint.buffer, packet, NORMAL << 10 | 1 << 5 | 1 << 2);
            let dci = endpoint.dci;
            self.endpoints.push(endpoint);
            self.registers
                .write32(self.doorbells + u64::from(slot) * 4, dci);
        }
        if let Some(storage) = storage {
            note!("NANO usb.storage port={}", port + 1);
            self.disks.push(storage);
        }
        Ok(())
    }
}

/// Pide el controlador al firmware, que puede estar usándolo.
fn take_over(registers: Registers, mut at: u64, tsc_khz: u64) {
    for _ in 0..64 {
        if at == 0 || at >= 0x1_0000 {
            return;
        }
        let header = registers.read32(at);
        if header & 0xFF == 1 {
            registers.write32(at, header | 1 << 24);
            settle(tsc_khz, 1000, || registers.read32(at) & 1 << 16 == 0);
            // Sin interrupciones de gestión del sistema.
            let control = registers.read32(at + 4);
            registers.write32(at + 4, control & 0x000E_1FEE | 0xE000_0000);
            return;
        }
        let next = u64::from(header >> 8 & 0xFF) * 4;
        at = if next == 0 { 0 } else { at + next };
    }
}

fn open(platform: &mut impl Bus, device: pci::Device) -> Result<Controller, &'static str> {
    let registers = Registers::open(platform, device, 0, 0x1_0000)?;
    let tsc_khz = platform.tsc_khz();
    let structure = registers.read32(0x04);
    let scratch = registers.read32(0x08);
    let capabilities = registers.read32(0x10);
    take_over(registers, u64::from(capabilities >> 16) * 4, tsc_khz);

    let operational = u64::from(registers.read8(0x00));
    let slots = (structure & 0xFF).min(16);
    let ports = structure >> 24;
    let halted = || registers.read32(operational + STATUS) & 1 != 0;
    registers.write32(operational + COMMAND, 0);
    if !settle(tsc_khz, 100, halted) {
        return Err("the USB controller does not stop");
    }
    registers.write32(operational + COMMAND, 2);
    let ready = || {
        registers.read32(operational + COMMAND) & 2 == 0
            && registers.read32(operational + STATUS) & 1 << 11 == 0
    };
    if !settle(tsc_khz, 1000, ready) {
        return Err("the USB controller does not finish resetting");
    }

    let contexts = page(platform)?;
    let buffers = (scratch >> 21 & 0x1F) << 5 | scratch >> 27;
    if buffers > 0 {
        let array = page(platform)?;
        for index in 0..u64::from(buffers.min(512)) {
            set64(array + index * 8, page(platform)?);
        }
        set64(contexts, array);
    }
    let command = Ring::new(platform)?;
    let events = page(platform)?;
    let table = page(platform)?;
    set64(table, events);
    set(table + 8, TRBS as u32);

    let mut controller = Controller {
        registers,
        operational,
        runtime: u64::from(registers.read32(0x18) & !0x1F),
        doorbells: u64::from(registers.read32(0x14) & !0x3),
        context: if capabilities & 4 != 0 { 64 } else { 32 },
        contexts,
        command,
        events,
        next_event: 0,
        cycle: 1,
        endpoints: Vec::new(),
        disks: Vec::new(),
        adapters: Vec::new(),
        radios: Vec::new(),
        // Reservada ya: no debe crecer con procesos en marcha.
        pending: VecDeque::with_capacity(64),
        tsc_khz,
        sleep: None,
    };
    controller.write(CONFIG, slots);
    registers.write64(operational + CONTEXTS, contexts);
    registers.write64(operational + COMMAND_RING, controller.command.base | 1);
    let interrupter = controller.runtime + 0x20;
    registers.write32(interrupter + 0x08, 1);
    registers.write64(interrupter + 0x18, events);
    registers.write64(interrupter + 0x10, table);
    controller.write(COMMAND, 1);

    for port in 0..ports {
        let register = PORTS + u64::from(port) * 0x10;
        let state = controller.read(register);
        if state & POWER == 0 {
            controller.write(register, state & !ACTIONS | POWER);
        }
    }
    // Tiempo para que los dispositivos aparezcan tras el reinicio.
    settle(tsc_khz, 200, || false);
    for port in 0..ports {
        let Some(speed) = controller.reset(port) else {
            continue;
        };
        // Un dispositivo que falle no impide usar los demás.
        let place = Place {
            port,
            route: 0,
            depth: 0,
            speed,
            tt: 0,
        };
        if let Err(reason) = controller.attach(platform, place) {
            note!("NANO usb.failed port={} {reason}", port + 1);
        }
    }
    Ok(controller)
}
