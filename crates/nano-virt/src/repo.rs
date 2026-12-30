//! Controladores del repositorio: catálogo y paquetes firmados, descargados por
//! HTTP y colocados con permisos por segmento en su propia zona. La identidad
//! sigue siendo escribible: la separación no protege del propio kernel.

use crate::devices::Platform;
use crate::{Physical, arch, println};
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::fmt::Write;
use ed25519_dalek::{Signature, VerifyingKey};
use nano_driver::virtio::Bus;
use nano_driver::{Block, Entry, Host, OK, PciDevice, VERSION, Watchdog};
use nano_kernel::catalog::{self, Catalog, Item};
use nano_kernel::https;
use nano_kernel::module::{Kind, Version};
use nano_kernel::net::Nic;
use nano_kernel::net_client::{Endpoint, FetchError};
use nano_kernel::netcfg::Config;
use nano_kernel::paging39::{self, PAGE};
use nano_kernel::pci::ConfigSpace;
use nano_kernel::{elf, package, pci};

/// 64 cifras hexadecimales; la pone `xtask`. Sin ella no se acepta nada.
const PUBLIC_KEY: Option<&str> = option_env!("NANO_PUBLIC_KEY");
/// Zona de los controladores, lejos de la identidad.
const BASE: u64 = 0x30_0000_0000;
// Cae dentro del espacio de usuario: la memoria de las aplicaciones va detrás.
const _: () = assert!(BASE + (1 << 30) <= nano_abi::HEAP_BASE);
/// Ninguna descarga ni imagen mide más.
const MAX_BYTES: usize = 128 * 1024;

fn public_key() -> Option<VerifyingKey> {
    let text = PUBLIC_KEY?.as_bytes();
    let digit = |b: u8| char::from(b).to_digit(16);
    let mut key = [0; 32];
    if text.len() != 64 {
        return None;
    }
    for (byte, pair) in key.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    VerifyingKey::from_bytes(&key).ok()
}

fn signed(data: &[u8], signature: &[u8; 64]) -> bool {
    public_key().is_some_and(|key| {
        key.verify_strict(data, &Signature::from_bytes(signature))
            .is_ok()
    })
}

/// `a.b.c.d:puerto`.
fn endpoint(text: &str) -> Option<([u8; 4], u16)> {
    let (host, port) = text.split_once(':')?;
    let mut address = [0; 4];
    let mut parts = host.split('.');
    for byte in &mut address {
        *byte = parts.next()?.parse().ok()?;
    }
    parts
        .next()
        .is_none()
        .then_some((address, port.parse().ok()?))
}

struct Client<'a> {
    nic: &'a mut dyn Nic,
    to: Endpoint,
    port: u16,
    /// Marcos propios donde llega cada respuesta.
    buffer: &'static mut [u8],
    khz: u64,
}

impl Client<'_> {
    fn download(&mut self, path: &str) -> Result<&[u8], &'static str> {
        self.port = self.port.wrapping_add(1);
        let khz = self.khz;
        let mut clock = || arch::counter() / khz;
        let pin = option_env!("NANO_REPO_KEY")
            .and_then(https::pin)
            .ok_or("no repository key")?;
        let body = https::get(
            self.nic,
            &self.to,
            self.port,
            path,
            self.buffer,
            &mut clock,
            &pin,
        )
        .map_err(|error| match error {
            FetchError::NoEntropy => "no randomness source",
            FetchError::Tls(_) => "TLS handshake failed",
            _ => "could not download",
        })?;
        Ok(&self.buffer[body])
    }
}

extern "C" fn config_read(
    context: *mut c_void,
    bus: u8,
    device: u8,
    function: u8,
    offset: u8,
) -> u32 {
    // SAFETY: `context` es la plataforma que se pasó a la entrada.
    unsafe { platform(context) }.read(bus, device, function, offset)
}

extern "C" fn config_write(
    context: *mut c_void,
    bus: u8,
    device: u8,
    function: u8,
    offset: u8,
    value: u32,
) {
    let target = pci::Device {
        bus,
        device,
        function,
        vendor: 0,
        id: 0,
        class: 0,
        subclass: 0,
        interface: 0,
    };
    // SAFETY: como en `config_read`.
    let platform = unsafe { platform(context) };
    let grant = platform.grant.as_ref();
    if grant.is_some_and(|g| g.owns(bus, device, function)) {
        platform.config_write(target, offset, value);
    } else {
        println!("NANO driver.denied config {bus:02x}:{device:02x}.{function}");
    }
}

extern "C" fn map_mmio(context: *mut c_void, address: u64, length: u64) -> bool {
    // SAFETY: como en `config_read`.
    let platform = unsafe { platform(context) };
    let Some(mut grant) = platform.grant.take() else {
        return false;
    };
    if grant.windows.is_none() {
        let device = grant.device;
        let write = |config: &mut Platform, offset, value| {
            config.config_write(device, offset, value);
        };
        grant.windows = Some(pci::windows(platform, write, device));
    }
    let allowed = grant.allowed(address, length);
    platform.grant = Some(grant);
    match allowed {
        Some(length) => platform.map_mmio(address, length).is_ok(),
        None => {
            println!("NANO driver.denied mmio {address:#x}");
            false
        }
    }
}

extern "C" fn page(context: *mut c_void) -> u64 {
    // SAFETY: como en `config_read`.
    let platform = unsafe { platform(context) };
    let Some(page) = platform.page() else {
        return 0;
    };
    if let Some(grant) = platform.grant.as_mut() {
        // Sin permiso en la IOMMU la página no le serviría.
        if !crate::iommu::allow(platform.frames, grant.device, page) {
            return 0;
        }
        grant.pages += 1;
    }
    page
}

extern "C" fn disk(context: *mut c_void, block: *const Block) {
    // SAFETY: la tabla es válida durante la llamada.
    let (platform, block) = unsafe { (platform(context), block.read()) };
    nano_driver::stops::holds();
    platform.disks.push(block);
}

extern "C" fn net(context: *mut c_void, card: *const nano_driver::nic::NetCard) {
    // SAFETY: como en `disk`.
    let (platform, card) = unsafe { (platform(context), card.read()) };
    nano_driver::stops::holds();
    platform.nics.push(card);
}

/// # Safety
/// `context` es la [`Platform`] que se pasó a la entrada, todavía viva.
unsafe fn platform<'a>(context: *mut c_void) -> &'a mut Platform<'a, 'a> {
    // SAFETY: garantizado por el llamador; el controlador no la llama a la vez.
    unsafe { &mut *context.cast::<Platform<'a, 'a>>() }
}

/// Coloca la imagen en `base` y devuelve su entrada y dónde acaba.
fn place(platform: &mut Platform, file: &[u8], base: u64) -> Result<(Entry, u64), &'static str> {
    let image = elf::parse(file, arch::ELF_MACHINE).ok_or("not an ELF of this architecture")?;
    let size = image.size().ok_or("invalid image")?;
    if size == 0 || size > MAX_BYTES as u64 || image.entry >= size {
        return Err("invalid image size");
    }
    let size = size.next_multiple_of(PAGE);
    let physical = platform
        .frames
        .alloc_contiguous((size / PAGE) as usize)
        .ok_or("out of memory for the image")?;
    // SAFETY: marcos contiguos recién reservados y mapeados en identidad.
    let memory = unsafe { core::slice::from_raw_parts_mut(physical as *mut u8, size as usize) };
    memory.fill(0);
    image.load(memory, base).ok_or("invalid relocations")?;
    let root = platform.root;
    for segment in image.segments() {
        if !segment.address.is_multiple_of(PAGE) {
            return Err("unaligned segment");
        }
        let kind = match (segment.write, segment.execute) {
            (true, true) => return Err("segmento escribible y ejecutable"),
            (true, false) => paging39::Kind::Data,
            (false, true) => paging39::Kind::Code,
            (false, false) => paging39::Kind::ReadOnly,
        };
        for offset in (0..segment.size).step_by(PAGE as usize) {
            let at = segment.address + offset;
            let mut tables = Physical {
                frames: &mut *platform.frames,
                count: 0,
            };
            paging39::map_at(
                &mut tables,
                arch::PAGING,
                root,
                base + at,
                physical + at,
                PAGE,
                kind,
            )
            .map_err(|_| "could not map the image")?;
        }
    }
    arch::sync_code(physical, size);
    // SAFETY: entrada de una imagen firmada como controlador, ya mapeada con
    // ejecución; su firma es la de `Entry` por contrato.
    let entry = unsafe { core::mem::transmute::<u64, Entry>(base + image.entry) };
    // Una página sin mapear separa cada controlador del siguiente.
    Ok((entry, base + size + PAGE))
}

extern "C" fn on_interrupt(
    context: *mut c_void,
    state: u64,
    handler: nano_driver::irq::Handler,
) -> bool {
    // SAFETY: como en `config_read`.
    let platform = unsafe { platform(context) };
    let Some(device) = platform.grant.as_ref().map(|grant| grant.device) else {
        return false;
    };
    attach(platform, device, state, handler)
}

/// Encamina las interrupciones de `device` hacia `handler`.
pub fn attach(
    platform: &mut Platform,
    device: pci::Device,
    state: u64,
    handler: nano_driver::irq::Handler,
) -> bool {
    if message(platform, device, state, handler) {
        return true;
    }
    // La patilla INTx que usa, de la 1 a la 4; 0 es ninguna.
    let pin = platform.read(device.bus, device.device, device.function, 0x3C) >> 8 & 0xFF;
    if pin == 0 {
        return false;
    }
    // Las máquinas `virt` reparten las cuatro líneas por ranura y patilla.
    let source = arch::PCI_IRQ + (u32::from(device.device) + pin - 1) % 4;
    if !nano_driver::irq::register(source, (device.vendor, device.id), state, handler) {
        return false;
    }
    // Bit 10: INTx desactivada.
    let command = platform.read(device.bus, device.device, device.function, 4) & 0xFFFF;
    platform.config_write(device, 4, command & !(1 << 10));
    arch::irq_enable(source);
    true
}

/// Aviso por mensaje (MSI o MSI-X), si la máquina tiene quien lo reciba.
fn message(
    platform: &mut Platform,
    device: pci::Device,
    state: u64,
    handler: nano_driver::irq::Handler,
) -> bool {
    // Solo tiene sentido pedir una línea si el dispositivo sabe mandarla.
    let msix = pci::msix_table(platform, device);
    let Some((address, line)) = arch::msi() else {
        return false;
    };
    let write = |platform: &mut Platform, offset, value| {
        platform.config_write(device, offset, value);
    };
    let enabled = pci::enable_msi(platform, write, device, address, line as u16)
        || msix.is_some_and(|table| {
            if Bus::map_mmio(platform, table, 16).is_err() {
                return false;
            }
            for (index, value) in [address, 0, line, 0].into_iter().enumerate() {
                // SAFETY: primera entrada de la tabla, dentro de la ventana PCI.
                unsafe { ((table + 4 * index as u64) as *mut u32).write_volatile(value) };
            }
            pci::enable_msix(platform, write, device)
        });
    if !enabled || !nano_driver::irq::register(line, (device.vendor, device.id), state, handler) {
        return false;
    }
    arch::msi_enable(line);
    true
}

/// Aquí ningún controlador de watchdog tiene versión, ni hay quien lo use.
extern "C" fn watchdog(_: *mut c_void, _: *const Watchdog) {}

fn run(
    platform: &mut Platform,
    entry: Entry,
    name: &str,
    devices: &[pci::Device],
) -> Result<usize, &'static str> {
    let mut active = 0;
    for &device in devices {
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
            tsc_khz: platform.tsc_khz(),
            config_read,
            config_write,
            map_mmio,
            page,
            disk,
            watchdog,
            usb_bulk: nano_driver::xhci::bulk,
            on_stop: nano_driver::stops::register,
            net,
            firmware: nano_driver::firmware::request,
            on_interrupt,
            wait: arch::wait,
        };
        nano_driver::stops::entering(name);
        platform.grant = Some(nano_kernel::device::Grant::new(device));
        // SAFETY: punteros válidos durante la llamada.
        let result = unsafe { entry(&host, &found) };
        if let Some(grant) = platform.grant.take() {
            nano_kernel::device::dma(device, grant.pages);
        }
        crate::iommu::report_faults(platform.frames);
        match result {
            OK => {
                nano_kernel::device::claimed(device, name);
                active += 1;
            }
            nano_driver::NOT_MINE => crate::iommu::release(platform.frames, device),
            _ => return Err("the driver could not start the device"),
        }
    }
    Ok(active)
}

pub struct Loaded {
    pub catalog: Catalog,
    pub programs: Vec<(String, Vec<u8>)>,
}

/// Lo que trae el propio volumen: un medio o un sistema sin conexión.
#[derive(Clone, Copy, Default)]
pub struct Local<'a> {
    pub catalog: Option<&'a [u8]>,
    pub packages: &'a [u8],
}

/// Cómo llegar al repositorio.
pub struct Online<'a> {
    pub nic: &'a mut dyn Nic,
    pub network: Config,
    pub repository: &'a str,
}

/// De dónde salen el catálogo y los paquetes: primero el volumen.
struct Source<'a> {
    local: Local<'a>,
    client: Option<Client<'a>>,
}

impl Source<'_> {
    fn catalog(&mut self) -> Result<&[u8], &'static str> {
        match (self.local.catalog, &mut self.client) {
            (Some(data), _) => Ok(data),
            (None, Some(client)) => client.download("/catalog"),
            (None, None) => Err("no catalog"),
        }
    }

    /// El paquete y de dónde viene.
    fn package(&mut self, name: &str, code: u16) -> Result<(&[u8], &'static str), &'static str> {
        if let Some(data) = package::find(self.local.packages, name, code) {
            return Ok((data, "medium"));
        }
        let client = self.client.as_mut().ok_or("not on this volume")?;
        let mut path = String::new();
        let _ = write!(path, "/{name}.{}.npk", arch::NAME);
        Ok((client.download(&path)?, "repository"))
    }
}

/// Pide el catálogo, carga los controladores que necesitan `devices` y trae
/// los programas de `selection`.
pub fn load(
    platform: &mut Platform,
    local: Local,
    online: Option<Online>,
    devices: &[pci::Device],
    selection: &[&str],
) -> Result<Loaded, &'static str> {
    let client = match online {
        None => None,
        Some(online) => {
            let (server, port) = endpoint(online.repository).ok_or("invalid repository address")?;
            let frames = platform
                .frames
                .alloc_contiguous(MAX_BYTES / PAGE as usize)
                .ok_or("out of memory to download")?;
            Some(Client {
                nic: online.nic,
                to: Endpoint {
                    network: online.network,
                    server,
                    port,
                },
                port: 49152 + (arch::counter() as u16 % 8000),
                // SAFETY: marcos contiguos propios, mapeados en identidad.
                buffer: unsafe { core::slice::from_raw_parts_mut(frames as *mut u8, MAX_BYTES) },
                khz: platform.tsc_khz().max(1),
            })
        }
    };
    let mut source = Source { local, client };

    let data = source.catalog()?;
    let (text, signature) = catalog::split_signed(data).ok_or("invalid catalog")?;
    if !signed(text, signature) {
        return Err("catalog with an invalid signature");
    }
    let text: Vec<u8> = text.to_vec();
    let text = core::str::from_utf8(&text).map_err(|_| "invalid catalog")?;
    let catalog = catalog::parse(text).map_err(|_| "invalid catalog")?;
    let plan = catalog
        .plan(
            selection,
            devices,
            arch::MODULE_ARCH,
            nano_abi::VERSION as u16,
            VERSION as u16,
        )
        .map_err(|_| "the catalog does not resolve this machine")?;
    let wanted: Vec<(&str, Version)> = plan
        .iter()
        .filter(|i: &&&Item| i.manifest.kind == Kind::Driver && !i.builtin)
        .map(|i| (i.manifest.name, i.manifest.version))
        .collect();
    let programs: Vec<(&str, Version)> = plan
        .iter()
        .filter(|i| i.manifest.kind != Kind::Driver && !i.builtin)
        .map(|i| (i.manifest.name, i.manifest.version))
        .collect();

    // SAFETY: el volumen vive hasta el final de esta función.
    unsafe { nano_driver::firmware::provide(source.local.packages, signed) };
    let mut base = BASE;
    for (name, version) in wanted {
        let mut origin = "";
        // Uno que falle no impide cargar los demás.
        let result = source
            .package(name, arch::DRIVER_PACKAGE)
            .and_then(|(data, from)| {
                origin = from;
                let found = package::driver(data, arch::DRIVER_PACKAGE, signed)
                    .map_err(|_| "paquete rechazado")?;
                if found.name != name || found.version != version {
                    return Err("the package is not the one in the catalog");
                }
                let (entry, next) = place(platform, found.data, base)?;
                base = next;
                run(platform, entry, name, devices)
            });
        match result {
            Ok(active) => {
                println!("NANO module.{name}=active devices={active} source={origin}")
            }
            Err(reason) => println!("NANO module.{name}=failed {reason}"),
        }
    }
    nano_driver::firmware::withdraw();
    let mut loaded = Vec::new();
    for (name, version) in programs {
        let result = source
            .package(name, arch::PROGRAM_PACKAGE)
            .and_then(|(data, _)| {
                let found = package::driver(data, arch::PROGRAM_PACKAGE, signed)
                    .map_err(|_| "rejected package")?;
                if found.name != name || found.version != version {
                    return Err("the package is not the one in the catalog");
                }
                Ok(found.data.to_vec())
            });
        match result {
            Ok(image) => loaded.push((String::from(name), image)),
            Err(reason) => println!("NANO package.rejected name={name} {reason}"),
        }
    }
    Ok(Loaded {
        catalog,
        programs: loaded,
    })
}
