//! Transporte virtio sobre PCI: negociación y colas. [`Transport`] es el caso
//! simple (una cola, una petición cada vez); la red maneja sus colas aparte.

use crate::irq::Handler;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_kernel::pci;

/// Lo que el transporte necesita de quien lo usa: el kernel o un controlador.
pub trait Bus: pci::ConfigSpace {
    fn config_write(&mut self, device: pci::Device, offset: u8, value: u32);
    fn map_mmio(&mut self, address: u64, length: u64) -> Result<(), &'static str>;
    /// Un marco mapeado sobre sí mismo.
    fn page(&mut self) -> Option<u64>;
    fn tsc_khz(&self) -> u64;
}

/// Contador de tiempo del procesador; `tsc_khz` es su frecuencia.
#[cfg(target_arch = "x86_64")]
fn rdtsc() -> u64 {
    // SAFETY: instrucción siempre disponible en x86-64.
    unsafe { core::arch::x86_64::_rdtsc() }
}

#[cfg(target_arch = "aarch64")]
fn rdtsc() -> u64 {
    let value;
    // SAFETY: el contador virtual se puede leer siempre.
    unsafe { core::arch::asm!("mrs {}, cntvct_el0", out(reg) value) };
    value
}

#[cfg(target_arch = "riscv64")]
fn rdtsc() -> u64 {
    let value;
    // SAFETY: OpenSBI permite leer `time` desde el modo S.
    unsafe { core::arch::asm!("rdtime {}", out(reg) value) };
    value
}

/// Espera activa a un dispositivo, medio segundo como mucho.
pub fn wait(tsc_khz: u64, ready: impl FnMut() -> bool) -> Result<(), &'static str> {
    wait_ms(tsc_khz, 500, ready)
}

pub fn wait_ms(
    tsc_khz: u64,
    milliseconds: u64,
    mut ready: impl FnMut() -> bool,
) -> Result<(), &'static str> {
    let deadline = rdtsc() + tsc_khz * milliseconds;
    while !ready() {
        if rdtsc() > deadline {
            return Err("the device does not respond");
        }
        core::hint::spin_loop();
    }
    Ok(())
}
/// Como [`wait_ms`], pero durmiendo entre miradas si hay `sleep`, que vuelve
/// con la siguiente interrupción o tic. El plazo es el mismo.
pub fn sleep_ms(
    sleep: Option<extern "C" fn()>,
    tsc_khz: u64,
    milliseconds: u64,
    mut ready: impl FnMut() -> bool,
) -> Result<(), &'static str> {
    let Some(sleep) = sleep else {
        return wait_ms(tsc_khz, milliseconds, ready);
    };
    let deadline = rdtsc() + tsc_khz * milliseconds;
    // Acabar puede consumir la respuesta: no se vuelve a preguntar.
    while !ready() {
        if rdtsc() > deadline {
            return Err("the device does not respond");
        }
        // Lo que acaba enseguida no llega a dormir.
        if wait_ms(tsc_khz, 1, &mut ready).is_ok() {
            break;
        }
        sleep();
    }
    Ok(())
}
// Registros de configuración común (virtio 1.0, 4.1.4.3).
const DEVICE_FEATURE_SELECT: u64 = 0x00;
const DEVICE_FEATURE: u64 = 0x04;
const DRIVER_FEATURE_SELECT: u64 = 0x08;
const DRIVER_FEATURE: u64 = 0x0C;
const STATUS: u64 = 0x14;
const QUEUE_SELECT: u64 = 0x16;
const QUEUE_SIZE: u64 = 0x18;
const QUEUE_VECTOR: u64 = 0x1A;
const QUEUE_ENABLE: u64 = 0x1C;
const QUEUE_NOTIFY_OFF: u64 = 0x1E;
const QUEUE_DESC: u64 = 0x20;
const QUEUE_DRIVER: u64 = 0x28;
const QUEUE_DEVICE: u64 = 0x30;
const COMMON_BYTES: u32 = 0x38;

const ACKNOWLEDGE: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
/// `VIRTIO_F_VERSION_1` es el bit 32: el bit 0 del segundo grupo.
const VERSION_1: u32 = 1;
const NEXT: u16 = 1;
pub const DEVICE_WRITES: u16 = 2;

// Todo lo compartido con el dispositivo cabe en un marco.
pub const SIZE: u16 = 8;
const AVAILABLE: u64 = 128;
const USED: u64 = 256;
const BUFFER: u64 = 512;
/// Bytes del marco de la cola libres para datos.
pub const SPACE: u64 = 4096 - BUFFER;

/// Tramo del búfer de una petición, en bytes desde [`Transport::buffer`].
#[derive(Clone, Copy)]
pub struct Part {
    pub offset: u64,
    pub length: u32,
    pub device_writes: bool,
}

/// # Safety
/// `address` debe ser MMIO o memoria compartida mapeada y alineada para `T`.
unsafe fn load_from<T: Copy>(address: u64) -> T {
    // SAFETY: garantizado por el llamador.
    unsafe { read_volatile(address as *const T) }
}

/// # Safety
/// Igual que [`load_from`].
unsafe fn store<T>(address: u64, value: T) {
    // SAFETY: garantizado por el llamador.
    unsafe { write_volatile(address as *mut T, value) }
}

/// Con línea, leer el registro la retira; por mensaje no hay nada que mirar.
extern "C" fn queue_interrupt(state: u64) -> bool {
    // SAFETY: `interrupts` preparó el marco y mapeó el registro que nombra.
    unsafe {
        let isr = load_from::<u64>(state);
        isr == 0 || load_from::<u8>(isr) & 1 != 0
    }
}

/// Dispositivo negociado, antes y después de `DRIVER_OK`.
pub struct Device {
    common: u64,
    notify: u64,
    notify_length: u32,
    multiplier: u32,
    /// Configuración del tipo de dispositivo, ya mapeada.
    config: Option<u64>,
}

impl Device {
    /// Acepta `VERSION_1` y los bits bajos de `features`, que deben ofrecerse.
    pub fn open(
        platform: &mut impl Bus,
        device: pci::Device,
        features: u32,
    ) -> Result<Self, &'static str> {
        let layout =
            nano_kernel::virtio::layout(platform, device).ok_or("no modern virtio interface")?;
        if layout.common.length < COMMON_BYTES {
            return Err("registros comunes incompletos");
        }
        platform.map_mmio(layout.common.address, u64::from(COMMON_BYTES))?;
        let config = match layout.device {
            Some(window) if window.length >= 8 => {
                platform.map_mmio(window.address, 8)?;
                Some(window.address)
            }
            _ => None,
        };
        // Espacio de memoria y maestro de bus (para que pueda hacer DMA).
        // Escribir ceros en los bits de estado no los borra.
        let command = platform.read(device.bus, device.device, device.function, 4) & 0xFFFF;
        platform.config_write(device, 4, command | 0b110);

        let common = layout.common.address;
        // SAFETY: `common` es el bloque de registros recién mapeado.
        unsafe {
            store::<u8>(common + STATUS, 0);
            wait(platform.tsc_khz(), || load_from::<u8>(common + STATUS) == 0)?;
            store::<u8>(common + STATUS, ACKNOWLEDGE);
            store::<u8>(common + STATUS, ACKNOWLEDGE | DRIVER);

            for (group, wanted) in [(0, features), (1, VERSION_1)] {
                store::<u32>(common + DEVICE_FEATURE_SELECT, group);
                if load_from::<u32>(common + DEVICE_FEATURE) & wanted != wanted {
                    return Err("required features are missing");
                }
                store::<u32>(common + DRIVER_FEATURE_SELECT, group);
                store::<u32>(common + DRIVER_FEATURE, wanted);
            }
            store::<u8>(common + STATUS, ACKNOWLEDGE | DRIVER | FEATURES_OK);
            if load_from::<u8>(common + STATUS) & FEATURES_OK == 0 {
                return Err("rejected the features");
            }
        }
        Ok(Self {
            common,
            notify: layout.notify.address,
            notify_length: layout.notify.length,
            multiplier: layout.notify_multiplier,
            config,
        })
    }

    pub fn queue(&mut self, platform: &mut impl Bus, index: u16) -> Result<Queue, &'static str> {
        let common = self.common;
        // SAFETY: registros comunes mapeados en `open`.
        unsafe {
            store::<u16>(common + QUEUE_SELECT, index);
            if load_from::<u16>(common + QUEUE_SIZE) < SIZE {
                return Err("queue too small");
            }
            store::<u16>(common + QUEUE_SIZE, SIZE);

            let offset =
                u64::from(load_from::<u16>(common + QUEUE_NOTIFY_OFF)) * u64::from(self.multiplier);
            if offset + 2 > u64::from(self.notify_length) {
                return Err("notify register out of range");
            }
            let notify = self.notify + offset;
            platform.map_mmio(notify, 2)?;

            let ring = platform.page().ok_or("out of memory for the queue")?;
            core::ptr::write_bytes(ring as *mut u8, 0, 4096);
            store::<u64>(common + QUEUE_DESC, ring);
            store::<u64>(common + QUEUE_DRIVER, ring + AVAILABLE);
            store::<u64>(common + QUEUE_DEVICE, ring + USED);
            store::<u16>(common + QUEUE_ENABLE, 1);
            Ok(Queue {
                ring,
                notify,
                index,
                next: 0,
                seen: 0,
            })
        }
    }

    /// Con MSI-X, la cola `index` avisa por la primera entrada de la tabla.
    fn queue_vector(&mut self, index: u16) {
        // SAFETY: registros comunes mapeados en `open`.
        unsafe {
            store::<u16>(self.common + QUEUE_SELECT, index);
            store::<u16>(self.common + QUEUE_VECTOR, 0);
        }
    }

    /// Encamina el aviso de la cola `index`. `false` si hay que sondear.
    pub fn interrupts<B: Bus>(
        &mut self,
        platform: &mut B,
        device: pci::Device,
        index: u16,
        register: impl FnOnce(&mut B, u64, Handler) -> bool,
    ) -> bool {
        let layout = nano_kernel::virtio::layout(platform, device);
        let Some(isr) = layout.and_then(|l| l.isr) else {
            return false;
        };
        if platform.map_mmio(isr.address, 1).is_err() {
            return false;
        }
        // El estado es el registro de la línea; se sabe cuál de las dos vías ha
        // elegido el kernel solo después de registrar.
        let Some(state) = platform.page() else {
            return false;
        };
        // SAFETY: marco recién reservado.
        unsafe { store::<u64>(state, isr.address) };
        if !register(platform, state, queue_interrupt) {
            return false;
        }
        if pci::message_signalled(platform, device) {
            // SAFETY: el mismo marco. Cero: el aviso es solo nuestro.
            unsafe { store::<u64>(state, 0) };
            self.queue_vector(index);
        }
        true
    }

    /// A partir de aquí el dispositivo usa las colas.
    pub fn start(&mut self) {
        let status = ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK;
        // SAFETY: registros comunes mapeados en `open`.
        unsafe { store::<u8>(self.common + STATUS, status) };
    }

    /// Que deje de tocar la memoria antes de abandonarlo.
    fn reset(&mut self) {
        // SAFETY: registros comunes mapeados en `open`.
        unsafe { store::<u8>(self.common + STATUS, 0) };
    }

    /// Primeros 8 bytes de la configuración del dispositivo.
    pub fn config_u64(&self) -> Option<u64> {
        // SAFETY: `config` se mapeó al abrir; se lee en dos mitades.
        self.config.map(|at| unsafe {
            u64::from(load_from::<u32>(at)) | (u64::from(load_from::<u32>(at + 4)) << 32)
        })
    }
}

/// Cola de [`SIZE`] descriptores en un marco propio; desde el byte 512 el marco
/// queda libre.
pub struct Queue {
    ring: u64,
    notify: u64,
    index: u16,
    next: u16,
    seen: u16,
}

impl Queue {
    /// Rellena el descriptor `slot`. `address` debe seguir siendo válida hasta
    /// que el dispositivo lo devuelva.
    pub fn describe(&mut self, slot: u16, address: u64, length: u32, flags: u16) {
        let at = self.ring + 16 * u64::from(slot % SIZE);
        // SAFETY: descriptor dentro del marco propio.
        unsafe {
            store::<u64>(at, address);
            store::<u32>(at + 8, length);
            store::<u16>(at + 12, flags);
            store::<u16>(at + 14, (slot + 1) % SIZE);
        }
    }

    /// Ofrece al dispositivo la cadena que empieza en `head`.
    pub fn publish(&mut self, head: u16) {
        let slot = u64::from(self.next % SIZE);
        self.next = self.next.wrapping_add(1);
        // SAFETY: anillo dentro del marco propio; `notify` está mapeado.
        unsafe {
            store::<u16>(self.ring + AVAILABLE + 4 + 2 * slot, head);
            fence(Ordering::SeqCst);
            store::<u16>(self.ring + AVAILABLE + 2, self.next);
            fence(Ordering::SeqCst);
            store::<u16>(self.notify, self.index);
        }
    }

    /// Siguiente cadena devuelta: cabeza y bytes escritos.
    pub fn pop(&mut self) -> Option<(u16, u32)> {
        // SAFETY: anillo usado dentro del marco propio.
        unsafe {
            if load_from::<u16>(self.ring + USED + 2) == self.seen {
                return None;
            }
            fence(Ordering::SeqCst);
            let at = self.ring + USED + 4 + 8 * u64::from(self.seen % SIZE);
            self.seen = self.seen.wrapping_add(1);
            Some((load_from::<u32>(at) as u16, load_from::<u32>(at + 4)))
        }
    }

    pub fn buffer_address(&self) -> u64 {
        self.ring + BUFFER
    }
}

/// Plazo de una petición, como el de los demás discos: un anfitrión cargado
/// tarda a veces más de un segundo, y al vencer se abandona el dispositivo.
const REQUEST_MS: u64 = 10_000;

pub struct Transport {
    device: Device,
    queue: Queue,
    tsc_khz: u64,
    sleep: Option<extern "C" fn()>,
}

impl Transport {
    pub fn open(platform: &mut impl Bus, device: pci::Device) -> Result<Self, &'static str> {
        let mut device = Device::open(platform, device, 0)?;
        let queue = device.queue(platform, 0)?;
        device.start();
        Ok(Self {
            device,
            queue,
            tsc_khz: platform.tsc_khz(),
            sleep: None,
        })
    }

    pub fn config_u64(&self) -> Option<u64> {
        self.device.config_u64()
    }

    /// Espera las peticiones por interrupción, si el kernel puede encaminarla.
    pub fn interrupts<B: Bus>(
        &mut self,
        platform: &mut B,
        device: pci::Device,
        register: impl FnOnce(&mut B, u64, Handler) -> bool,
        sleep: extern "C" fn(),
    ) {
        if self.device.interrupts(platform, device, 0, register) {
            self.sleep = Some(sleep);
        }
    }

    /// Memoria de [`SPACE`] bytes que comparten controlador y dispositivo.
    pub fn buffer(&mut self) -> &mut [u8] {
        let address = self.queue.buffer_address();
        // SAFETY: parte del marco propio; no hay ninguna petición en vuelo.
        unsafe { core::slice::from_raw_parts_mut(address as *mut u8, SPACE as usize) }
    }

    /// Envía una petición encadenando `parts` y espera. Devuelve cuántos bytes
    /// escribió el dispositivo.
    pub fn request(&mut self, parts: &[Part]) -> Result<u32, &'static str> {
        let fits = |p: &Part| p.offset + u64::from(p.length) <= SPACE;
        if parts.is_empty() || parts.len() > SIZE as usize || !parts.iter().all(fits) {
            return Err("invalid request");
        }
        let buffer = self.queue.buffer_address();
        for (index, part) in parts.iter().enumerate() {
            let mut flags = if part.device_writes { DEVICE_WRITES } else { 0 };
            if index + 1 < parts.len() {
                flags |= NEXT;
            }
            let address = buffer + part.offset;
            self.queue
                .describe(index as u16, address, part.length, flags);
        }
        self.queue.publish(0);
        let mut written = None;
        let queue = &mut self.queue;
        let done = sleep_ms(self.sleep, self.tsc_khz, REQUEST_MS, || {
            written = queue.pop();
            written.is_some()
        });
        if done.is_err() {
            self.device.reset();
        }
        done?;
        written.map(|(_, length)| length).ok_or("no response")
    }
}
