//! Carga controladores distribuidos como paquetes: comprueba la firma, coloca
//! la imagen en su propia zona con permisos por sección y llama a su entrada.
//! La misma memoria sigue siendo escribible por la identidad: la separación
//! entre escritura y ejecución no protege del propio kernel.

use crate::hardware::Ports;
use crate::modules::Platform;
use crate::packages;
use crate::serial::Serial;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use nano_driver::irq::Handler;
use nano_driver::nic::{Loaded, NetCard};
use nano_driver::{Block, Entry, Host, NOT_MINE, OK, PciDevice, VERSION, Watchdog};
use nano_kernel::device::Grant;
use nano_kernel::install::{Disk, DiskError};
use nano_kernel::memory::PAGE_SIZE;
use nano_kernel::package::Package;
use nano_kernel::paging_x86_64::{NO_EXECUTE, WRITE};
use nano_kernel::{pci, pe};

/// Zona de los controladores, lejos de la identidad y de los procesos. Todos
/// se cargan antes del primer proceso, así que sus tablas la comparten.
const BASE: u64 = 0x2000_0000_0000;

pub struct Loader {
    next: u64,
    /// Controladores ya en memoria.
    loaded: Vec<String>,
    /// Dispositivos que ya maneja alguno.
    pub claimed: Vec<pci::Device>,
}

struct External(Block);

/// Un disco USB visto como dispositivo, en un bus PCI que no se usa: su clase
/// es la de la interfaz USB y `device`, su número para las transferencias.
pub fn usb_storage(handle: u8) -> pci::Device {
    pci::Device {
        bus: nano_driver::USB_BUS,
        device: handle,
        function: 0,
        vendor: 0,
        id: 0,
        class: 0x08,
        subclass: 0x06,
        interface: 0x50,
    }
}

impl Disk for External {
    fn sectors(&self) -> u64 {
        self.0.sectors
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        let read = self.0.read.ok_or(DiskError)?;
        read(self.0.context, sector, data.as_mut_ptr(), data.len())
            .then_some(())
            .ok_or(DiskError)
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        let write = self.0.write.ok_or(DiskError)?;
        write(self.0.context, sector, data.as_ptr(), data.len())
            .then_some(())
            .ok_or(DiskError)
    }
}

/// # Safety
/// `context` es la [`Platform`] que se pasó a la entrada, todavía viva.
unsafe fn platform<'a>(context: *mut c_void) -> &'a mut Platform<'a> {
    // SAFETY: garantizado por el llamador; el controlador no la llama a la vez.
    unsafe { &mut *context.cast::<Platform<'a>>() }
}

/// Bases de los controladores de disco que declara ACPI.
static ACPI_STORAGE: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

/// Anota un controlador SDHCI de ACPI.
pub fn declare_storage(base: u32) {
    for slot in &ACPI_STORAGE {
        let free = slot.compare_exchange(0, base, Relaxed, Relaxed);
        if base == 0 || free.is_ok() || free == Err(base) {
            return;
        }
    }
}

/// Su base y el dispositivo con el que se ofrece a los controladores.
pub fn acpi_storage() -> impl Iterator<Item = (u32, pci::Device)> {
    ACPI_STORAGE.iter().enumerate().filter_map(|(index, slot)| {
        let base = slot.load(Relaxed);
        let device = pci::Device {
            bus: nano_driver::ACPI_BUS,
            device: index as u8,
            function: 0,
            vendor: 0x8086,
            id: 0,
            class: 0x08,
            subclass: 0x05,
            interface: 0x01,
        };
        (base != 0).then_some((base, device))
    })
}

/// Dónde está la configuración de cada disco detrás de VMD.
static VMD: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// El controlador VMD de cada disco: su DMA sale con el identificador de este.
static VMD_OWNER: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

/// Anota los discos de la ventana VMD mapeada en `base` y devuelve cómo se
/// ofrecen a los controladores.
pub fn behind_vmd(controller: pci::Device, base: u64, size: u64) -> Vec<pci::Device> {
    // SAFETY: dentro de la ventana, que quien llama ha mapeado.
    let read = |at: u64| unsafe { core::ptr::read_volatile((base + at) as *const u32) };
    let mut devices = Vec::new();
    for child in nano_kernel::vmd::children(size, read) {
        let Some(index) = VMD.iter().position(|s| s.load(Relaxed) == 0) else {
            break;
        };
        VMD[index].store(base + child.offset, Relaxed);
        VMD_OWNER[index].store(
            u32::from_le_bytes([controller.bus, controller.device, controller.function, 0]),
            Relaxed,
        );
        devices.push(pci::Device {
            bus: nano_driver::VMD_BUS,
            device: index as u8,
            function: 0,
            vendor: child.vendor,
            id: child.id,
            class: child.class,
            subclass: child.subclass,
            interface: child.interface,
        });
    }
    devices
}

/// A quién dar paso en la IOMMU para la memoria de `device`.
fn dma_source(device: pci::Device) -> pci::Device {
    if device.bus != nano_driver::VMD_BUS {
        return device;
    }
    let owner = VMD_OWNER.get(usize::from(device.device));
    let [bus, device_number, function, _] = owner.map_or(0, |o| o.load(Relaxed)).to_le_bytes();
    pci::Device {
        bus,
        device: device_number,
        function,
        ..device
    }
}

/// El registro `offset` de la configuración de un disco detrás de VMD.
fn vmd_register(device: u8, offset: u8) -> Option<*mut u32> {
    let base = VMD.get(usize::from(device))?.load(Relaxed);
    (base != 0).then(|| (base + u64::from(offset & !3)) as *mut u32)
}

fn read_config(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    if bus == nano_driver::VMD_BUS {
        // SAFETY: configuración dentro de la ventana mapeada.
        return vmd_register(device, offset).map_or(u32::MAX, |r| unsafe { r.read_volatile() });
    }
    pci::ConfigSpace::read(&mut Ports, bus, device, function, offset)
}

extern "C" fn config_read(_: *mut c_void, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    // No tiene configuración PCI: solo su BAR 0.
    if bus == nano_driver::ACPI_BUS {
        let slot = ACPI_STORAGE.get(usize::from(device));
        return match offset {
            0x10 => slot.map_or(0, |s| s.load(Relaxed)),
            _ => 0,
        };
    }
    read_config(bus, device, function, offset)
}

extern "C" fn config_write(
    context: *mut c_void,
    bus: u8,
    device: u8,
    function: u8,
    offset: u8,
    value: u32,
) {
    if bus == nano_driver::ACPI_BUS {
        return;
    }
    // SAFETY: como en `map_mmio`.
    let grant = unsafe { platform(context) }.grant.as_ref();
    if grant.is_some_and(|g| g.owns(bus, device, function)) {
        match vmd_register(device, offset).filter(|_| bus == nano_driver::VMD_BUS) {
            // SAFETY: como en `read_config`.
            Some(register) => unsafe { register.write_volatile(value) },
            None => Ports.write(bus, device, function, offset, value),
        }
    } else {
        let _ = writeln!(
            Serial,
            "NANO driver.denied config {bus:02x}:{device:02x}.{function}"
        );
    }
}

extern "C" fn map_mmio(context: *mut c_void, address: u64, length: u64) -> bool {
    // SAFETY: el kernel solo entrega esta función junto a su `context`.
    let platform = unsafe { platform(context) };
    let Some(grant) = platform.grant.as_mut() else {
        return false;
    };
    if grant.windows.is_none() {
        let write = |_: &mut Ports, offset, value| {
            let d = grant.device;
            Ports.write(d.bus, d.device, d.function, offset, value);
        };
        let found = pci::windows(&mut Ports, write, grant.device);
        grant.windows = Some(found);
    }
    let Some(length) = grant.allowed(address, length) else {
        let _ = writeln!(Serial, "NANO driver.denied mmio {address:#x}");
        return false;
    };
    platform.map_mmio(address, length).is_ok()
}

extern "C" fn page(context: *mut c_void) -> u64 {
    // SAFETY: como en `map_mmio`.
    let platform = unsafe { platform(context) };
    let Some(frame) = platform.frames.alloc() else {
        return 0;
    };
    // SAFETY: marco libre recién reservado y mapeado en identidad.
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
    if let Some(grant) = platform.grant.as_mut() {
        // Sin permiso en la IOMMU la página no le serviría.
        let source = dma_source(grant.device);
        if source.bus != nano_driver::ACPI_BUS
            && !crate::iommu::allow(platform.frames, source, frame)
        {
            return 0;
        }
        grant.pages += 1;
    }
    frame
}

extern "C" fn disk(context: *mut c_void, block: *const Block) {
    // SAFETY: como en `map_mmio`; la tabla es válida durante la llamada.
    let (platform, block) = unsafe { (platform(context), block.read()) };
    nano_driver::stops::holds();
    platform.disks.push(Box::new(External(block)));
}

extern "C" fn net(context: *mut c_void, card: *const NetCard) {
    // SAFETY: como en `disk`.
    let (platform, card) = unsafe { (platform(context), card.read()) };
    nano_driver::stops::holds();
    platform.nics.push(Box::new(Loaded(card)));
}

extern "C" fn on_interrupt(context: *mut c_void, state: u64, handler: Handler) -> bool {
    // SAFETY: como en `map_mmio`.
    let platform = unsafe { platform(context) };
    let device = platform.grant.as_ref().map(|grant| grant.device);
    // Lo de ACPI se sondea.
    device.is_some_and(|device| {
        device.bus < nano_driver::VMD_BUS && crate::irq::attach(platform, device, state, handler)
    })
}

extern "C" fn watchdog(_: *mut c_void, watchdog: *const Watchdog) {
    // SAFETY: la estructura es válida durante la llamada.
    crate::power::register(unsafe { watchdog.read() });
}

impl Loader {
    pub const fn new() -> Self {
        Self {
            next: BASE,
            loaded: Vec::new(),
            claimed: Vec::new(),
        }
    }

    /// Coloca la imagen y devuelve su entrada.
    fn place(&mut self, platform: &mut Platform, file: &[u8]) -> Result<Entry, &'static str> {
        let image = pe::parse(file).ok_or("not a PE image")?;
        let size = image.size().next_multiple_of(PAGE_SIZE);
        if size == 0 || image.entry >= size {
            return Err("invalid image size");
        }
        let pages = (size / PAGE_SIZE) as usize;
        let physical = platform
            .frames
            .alloc_contiguous(pages)
            .ok_or("out of memory for the image")?;
        // SAFETY: marcos contiguos recién reservados y mapeados en identidad.
        let memory = unsafe { core::slice::from_raw_parts_mut(physical as *mut u8, size as usize) };
        memory.fill(0);
        for section in image.sections() {
            let from = section.file_offset as usize;
            let length = section.file_size.min(section.size) as usize;
            let source = file.get(from..from + length).ok_or("truncated section")?;
            let to = section.address as usize;
            memory
                .get_mut(to..to + length)
                .ok_or("section outside the image")?
                .copy_from_slice(source);
        }
        let base = self.next;
        image.relocate(memory, base).ok_or("invalid relocations")?;
        for section in image.sections() {
            if !section.address.is_multiple_of(PAGE_SIZE) {
                return Err("unaligned section");
            }
            let flags = match (section.write, section.execute) {
                (true, true) => return Err("writable and executable section"),
                (true, false) => WRITE | NO_EXECUTE,
                (false, true) => 0,
                (false, false) => NO_EXECUTE,
            };
            for offset in (0..section.size).step_by(PAGE_SIZE as usize) {
                let at = section.address + offset;
                platform
                    .paging
                    .map_page(platform.frames, base + at, physical + at, flags)
                    .map_err(|_| "could not map the image")?;
            }
        }
        // Una página sin mapear separa cada controlador del siguiente.
        self.next = base + size + PAGE_SIZE;
        // SAFETY: entrada de una imagen firmada como controlador, ya mapeada
        // con ejecución; su firma es la de `Entry` por contrato.
        Ok(unsafe { core::mem::transmute::<u64, Entry>(base + image.entry) })
    }

    /// Carga un paquete de controlador, ya verificado, y le ofrece los
    /// dispositivos libres.
    fn load(
        &mut self,
        platform: &mut Platform,
        package: &Package,
        devices: &[pci::Device],
    ) -> Result<usize, &'static str> {
        if !package.driver {
            return Err("the package is not a driver");
        }
        let entry = self.place(platform, package.data)?;
        let mut active = 0;
        for &device in devices {
            if self.claimed.contains(&device) {
                continue;
            }
            let found = PciDevice {
                bus: device.bus,
                device: device.device,
                function: device.function,
                class: device.class,
                subclass: device.subclass,
                interface: device.interface,
                vendor: device.vendor,
                id: device.id,
            };
            let context = (platform as *mut Platform).cast::<c_void>();
            let host = Host {
                version: VERSION,
                context,
                tsc_khz: platform.tsc_khz,
                config_read,
                config_write,
                map_mmio,
                page,
                disk,
                watchdog,
                usb_bulk: crate::modules::usb_input::bulk,
                on_stop: nano_driver::stops::register,
                net,
                firmware: nano_driver::firmware::request,
                on_interrupt,
                wait: crate::timer::wait,
            };
            nano_driver::stops::entering(package.name);
            let mut grant = Grant::new(device);
            if device.bus == nano_driver::ACPI_BUS {
                // Sus registros son lo único que puede tocar.
                let base = config_read(context, device.bus, device.device, 0, 0x10);
                grant.windows = Some(alloc::vec![(u64::from(base), 0x1000)]);
            }
            if device.bus == nano_driver::VMD_BUS {
                // Sus BAR no se miden: bastan los registros de NVMe o AHCI.
                let bar = |at| config_read(context, device.bus, device.device, 0, at);
                let wide = |low: u32, high: u32| u64::from(high) << 32 | u64::from(low & !0xF);
                grant.windows = Some(match device.subclass {
                    0x08 => alloc::vec![(wide(bar(0x10), bar(0x14)), 0x4000)],
                    _ => alloc::vec![(wide(bar(0x24), 0), 0x2000)],
                });
            }
            platform.grant = Some(grant);
            // SAFETY: punteros válidos durante la llamada.
            let result = unsafe { entry(&host, &found) };
            if let Some(grant) = platform.grant.take() {
                nano_kernel::device::dma(dma_source(device), grant.pages);
            }
            crate::iommu::report_faults(platform.frames);
            match result {
                OK => {
                    self.claimed.push(device);
                    // Los que no están en PCI no tienen permiso de DMA que quitar.
                    if device.bus < nano_driver::VMD_BUS {
                        nano_kernel::device::claimed(device, package.name);
                    }
                    active += 1;
                }
                NOT_MINE => {
                    if device.bus < nano_driver::VMD_BUS {
                        crate::iommu::release(platform.frames, device);
                    }
                }
                _ => return Err("the driver could not start the device"),
            }
        }
        Ok(active)
    }

    /// Carga lo que falte de `bundle` e informa de cada controlador.
    pub fn load_bundle(&mut self, platform: &mut Platform, bundle: &[u8], devices: &[pci::Device]) {
        // SAFETY: `bundle` vive hasta el final de esta función.
        unsafe { nano_driver::firmware::provide(bundle, packages::signed) };
        let (accepted, _) = packages::verify(bundle);
        for package in accepted {
            if self.loaded.iter().any(|name| name == package.name) {
                continue;
            }
            let name = package.name;
            let _ = match self.load(platform, &package, devices) {
                Ok(active) => {
                    self.loaded.push(name.into());
                    writeln!(
                        Serial,
                        "NANO module.{name}=active devices={active} source=package"
                    )
                }
                Err(reason) => writeln!(Serial, "NANO module.{name}=failed {reason}"),
            };
        }
        nano_driver::firmware::withdraw();
    }
}
