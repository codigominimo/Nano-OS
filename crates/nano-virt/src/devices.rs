//! PCIe y los controladores de las máquinas `virt`. Sin firmware que lo haga,
//! el kernel reparte aquí las direcciones de los dispositivos. La red y la
//! aleatoriedad van enlazadas; el disco llega del repositorio.

use crate::{Physical, arch, fail, println, repo, screen, setup};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};
use nano_driver::Block;
use nano_driver::nic::{Loaded, NetCard};
use nano_driver::virtio::{Bus, Part, Transport};
use nano_driver::virtio_net;
use nano_kernel::fat;
use nano_kernel::fdt::PciHost;
use nano_kernel::install::Disk;
use nano_kernel::memory::FrameAllocator;
use nano_kernel::net::{Nic, Service};
use nano_kernel::netcfg::{self, Config};
use nano_kernel::pci::{self, ConfigSpace};

const MAX_DEVICES: usize = 16;

/// Espacio de configuración del bus 0, mapeado en memoria (ECAM).
struct Ecam(u64);

impl Ecam {
    fn at(&self, device: u8, function: u8, offset: u8) -> *mut u32 {
        let slot = (u64::from(device) << 15) | (u64::from(function) << 12);
        (self.0 + slot + u64::from(offset & !3)) as *mut u32
    }

    fn put(&mut self, device: pci::Device, offset: u8, value: u32) {
        let at = self.at(device.device, device.function, offset);
        // SAFETY: como en `read`.
        unsafe { at.write_volatile(value) }
    }
}

impl ConfigSpace for Ecam {
    fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
        if bus != 0 {
            return u32::MAX;
        }
        // SAFETY: dentro del megabyte del bus 0, mapeado como dispositivo.
        unsafe { self.at(device, function, offset).read_volatile() }
    }
}

/// Lo encontrado, con las direcciones ya repartidas.
pub struct Found {
    ecam: u64,
    devices: [Option<pci::Device>; MAX_DEVICES],
    /// Tramo de la ventana que usan los dispositivos.
    pub window: (u64, u64),
}

/// Antes de paginar: enumera el bus 0 y asigna sus BAR.
pub fn assign(host: &PciHost) -> Found {
    let mut ecam = Ecam(host.ecam);
    let mut devices = [None; MAX_DEVICES];
    let mut count = 0;
    pci::scan(&mut ecam, |device| {
        if let Some(slot) = devices.get_mut(count) {
            *slot = Some(device);
            count += 1;
        }
    });
    let (start, end) = host.window;
    let mut next = start;
    for device in devices.iter().flatten() {
        let write = |ecam: &mut Ecam, offset, value| ecam.put(*device, offset, value);
        if !pci::assign_bars(&mut ecam, write, *device, &mut next, end) {
            fail("too many PCI devices");
        }
    }
    Found {
        ecam: host.ecam,
        devices,
        window: (
            start,
            next.next_multiple_of(nano_kernel::paging39::BLOCK).min(end),
        ),
    }
}

/// Dónde está la configuración PCI, para volver a ella al apagar.
static ECAM: AtomicU64 = AtomicU64::new(0);

/// Deja quietos los controladores antes de apagar o reiniciar.
pub fn shutdown() {
    let drivers = nano_driver::stops::run();
    let base = ECAM.load(Ordering::Relaxed);
    let devices = if base == 0 {
        0
    } else {
        nano_kernel::device::quiesce(&mut Ecam(base), |ecam, d, value| ecam.put(d, 4, value))
    };
    println!("NANO shutdown drivers={drivers} devices={devices}");
}

/// `rmmod`.
pub fn remove(name: &[u8], admin: bool, out: &mut dyn core::fmt::Write) {
    let base = ECAM.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let write = |ecam: &mut Ecam, d: pci::Device, value| ecam.put(d, 4, value);
    nano_driver::stops::rmmod(name, admin, &mut Ecam(base), write, out);
}

/// Lo que se presta a los controladores, enlazados o descargados.
pub struct Platform<'a, 'b> {
    ecam: Ecam,
    pub frames: &'a mut FrameAllocator<'b>,
    window: (u64, u64),
    /// Tabla raíz, para mapear lo que se descargue.
    pub root: u64,
    pub disks: Vec<Block>,
    /// Tarjetas que entregan los controladores cargados.
    pub nics: Vec<NetCard>,
    khz: u64,
    /// El dispositivo que se está ofreciendo a un controlador.
    pub grant: Option<nano_kernel::device::Grant>,
}

impl ConfigSpace for Platform<'_, '_> {
    fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
        self.ecam.read(bus, device, function, offset)
    }
}

impl Bus for Platform<'_, '_> {
    fn config_write(&mut self, device: pci::Device, offset: u8, value: u32) {
        self.ecam.put(device, offset, value);
    }

    /// La ventana usada ya está mapeada: solo se comprueba.
    fn map_mmio(&mut self, address: u64, length: u64) -> Result<(), &'static str> {
        let end = address.checked_add(length);
        (address >= self.window.0 && end.is_some_and(|end| end <= self.window.1))
            .then_some(())
            .ok_or("register outside the PCI window")
    }

    fn page(&mut self) -> Option<u64> {
        nano_kernel::paging39::Tables::alloc(&mut Physical {
            frames: &mut *self.frames,
            count: 0,
        })
    }

    fn tsc_khz(&self) -> u64 {
        self.khz
    }
}

/// Enciende la tarjeta y pide dirección por DHCP.
fn network(
    platform: &mut Platform,
    device: pci::Device,
) -> Result<(virtio_net::Card, Option<Config>), &'static str> {
    let mut card = virtio_net::open(platform, device)?;
    card.interrupts(platform, device, |platform, state, handler| {
        crate::repo::attach(platform, device, state, handler)
    });
    let [a, b, c, d, e, f] = card.mac();
    println!("NANO module.virtio-net=active mac={a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}");
    let khz = platform.tsc_khz().max(1);
    let mut clock = || arch::counter() / khz;
    let config = match netcfg::dhcp(&mut card, arch::counter() as u32, &mut clock) {
        Ok(config) => {
            let [a, b, c, d] = config.ip;
            println!("NANO net.ip={a}.{b}.{c}.{d} source=dhcp");
            Some(config)
        }
        Err(error) => {
            println!("NANO net.dhcp=failed {error:?}");
            None
        }
    };
    Ok((card, config))
}

/// El dispositivo con el que se ofrece a los controladores el disco USB handle.
fn usb_storage(handle: u8) -> pci::Device {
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

/// Pide dirección para una tarjeta que no es `virtio-net`.
fn leased(platform: &Platform, mut card: Box<dyn Nic>) -> Option<(Box<dyn Nic>, Config)> {
    let khz = platform.tsc_khz().max(1);
    let mut clock = || arch::counter() / khz;
    match netcfg::dhcp(card.as_mut(), arch::counter() as u32, &mut clock) {
        Ok(config) => {
            let [a, b, c, d] = config.ip;
            println!("NANO net.ip={a}.{b}.{c}.{d} source=dhcp");
            Some((card, config))
        }
        Err(error) => {
            println!("NANO net.dhcp=failed {error:?}");
            None
        }
    }
}

fn random(platform: &mut Platform, device: pci::Device) -> Result<(), &'static str> {
    let mut transport = Transport::open(platform, device)?;
    let written = transport.request(&[Part {
        offset: 0,
        length: 16,
        device_writes: true,
    }])?;
    if written == 0 || transport.buffer()[..16] == [0; 16] {
        return Err("no random data");
    }
    nano_kernel::entropy::add(&transport.buffer()[..16]);
    println!("NANO module.virtio-rng=active bytes={written}");
    Ok(())
}

/// Lee el principio de cada disco que entregaron los controladores.
fn check(platform: &mut Platform) {
    let Some(data) = platform.page() else {
        fail("out of memory to read the disk");
    };
    for disk in &platform.disks {
        // SAFETY: marco propio, mapeado en identidad.
        let buffer = unsafe { core::slice::from_raw_parts_mut(data as *mut u8, 512) };
        let read = disk.read;
        if !read.is_some_and(|read| read(disk.context, 0, buffer.as_mut_ptr(), 512)) {
            println!("NANO disk=failed lectura");
            continue;
        }
        let first = buffer[..16].split(|&b| b == 0).next().unwrap_or_default();
        let first = core::str::from_utf8(first).unwrap_or("?");
        println!("NANO disk sectors={} first={first:?}", disk.sectors);
        // Solo la imagen de prueba escribe en el disco.
        #[cfg(feature = "selftest-disk-write")]
        {
            buffer.fill(0);
            buffer[..10].copy_from_slice(b"NANO-WRITE");
            let write = disk.write;
            if write.is_some_and(|write| write(disk.context, 1, buffer.as_ptr(), 512)) {
                println!("NANO disk.write=ok");
            }
        }
    }
}

/// Lo que queda para los programas tras poner en marcha los dispositivos.
#[derive(Default)]
pub struct Started {
    pub net: Option<Service>,
    /// Nombre e imagen de los programas de los perfiles elegidos.
    pub programs: Vec<(String, Vec<u8>)>,
    pub disks: Vec<Box<dyn Disk>>,
}

/// Con la paginación activa: pone en marcha lo que reconozca y pide al
/// repositorio los controladores de lo demás.
pub fn start(
    found: &Found,
    frames: &mut FrameAllocator,
    root: u64,
    khz: u64,
    repository: &str,
    volume: Option<&[u8]>,
) -> Started {
    ECAM.store(found.ecam, Ordering::Relaxed);
    let mut platform = Platform {
        ecam: Ecam(found.ecam),
        frames,
        window: found.window,
        root,
        disks: Vec::new(),
        nics: Vec::new(),
        khz,
        grant: None,
    };
    let mut link = None;
    let mut others = Vec::new();
    for &device in found.devices.iter().flatten() {
        println!(
            "NANO pci 00:{:02x}.{} {:04x}:{:04x}",
            device.device, device.function, device.vendor, device.id
        );
        let resources = pci::resources(&mut platform.ecam, device);
        nano_kernel::device::found(device, &resources);
        if virtio_net::matches(device) {
            match network(&mut platform, device) {
                Ok((card, config)) => {
                    nano_kernel::device::claimed(device, "virtio-net");
                    link = config
                        .map(|config| (Box::new(card) as Box<dyn Nic>, config))
                        .or(link);
                }
                Err(reason) => println!("NANO module.virtio-net=failed {reason}"),
            }
        } else if device.vendor == 0x1AF4 && device.id == 0x1050 {
            match screen::open_display(&mut platform, device) {
                Ok(_) => nano_kernel::device::claimed(device, "virtio-gpu"),
                Err(reason) => println!("NANO module.virtio-gpu=failed {reason}"),
            }
        } else if device.vendor == 0x1AF4 && device.id == 0x1052 {
            match screen::open_input(&mut platform, device) {
                Ok(_) => nano_kernel::device::claimed(device, "virtio-input"),
                Err(reason) => println!("NANO module.virtio-input=failed {reason}"),
            }
        } else if device.vendor == 0x1AF4 && matches!(device.id, 0x1005 | 0x1044) {
            match random(&mut platform, device) {
                Ok(_) => nano_kernel::device::claimed(device, "virtio-rng"),
                Err(reason) => println!("NANO module.virtio-rng=failed {reason}"),
            }
        } else if (device.class, device.subclass, device.interface) == (0x0C, 0x03, 0x30) {
            nano_driver::xhci::on_print(|text| {
                let _ = crate::Serial.write_str(text);
            });
            match nano_driver::xhci::start(&mut platform, device) {
                Ok(()) => {
                    if let Some(state) = nano_driver::virtio::Bus::page(&mut platform) {
                        let register = |state, handler| {
                            crate::repo::attach(&mut platform, device, state, handler)
                        };
                        nano_driver::xhci::interrupts(state, register, arch::wait);
                    }
                    nano_kernel::device::claimed(device, "usb-input")
                }
                Err(reason) => println!("NANO module.usb-input=failed {reason}"),
            }
        } else {
            others.push(device);
        }
    }
    // Los discos USB se ofrecen a los controladores como un dispositivo más.
    for handle in 0..nano_driver::xhci::storage().min(8) {
        others.push(usb_storage(handle as u8));
    }
    // La red USB va enlazada: sirve también para descargar.
    for card in nano_driver::xhci::cards() {
        if link.is_none() {
            link = leased(&platform, card);
        }
    }
    let file = |name| volume.and_then(|v| fat::read(v, name));
    let local = repo::Local {
        catalog: file(b"CATALOG    "),
        packages: file(b"PACKAGES   ").unwrap_or_default(),
    };
    if local.catalog.is_none() {
        if repository.is_empty() {
            println!("NANO repository=absent");
            return Started::default();
        }
        if link.is_none() {
            println!("NANO repository=unreachable no network");
            return Started::default();
        }
    }
    // Los perfiles que se eligieron al instalar.
    let profiles = volume
        .and_then(|v| fat::read(v, b"PROFILES   "))
        .and_then(|text| core::str::from_utf8(text).ok())
        .unwrap_or_default();
    let selection: Vec<&str> = profiles.split_whitespace().collect();
    let mut programs = Vec::new();
    let online = link
        .as_mut()
        .filter(|_| !repository.is_empty())
        .map(|(card, config)| repo::Online {
            nic: card.as_mut(),
            network: *config,
            repository,
        });
    let connected = online.is_some();
    match repo::load(&mut platform, local, online, &others, &selection) {
        Ok(loaded) => {
            programs = loaded.programs;
            if let Some(volume) = volume {
                setup::install(&mut platform, volume, &loaded.catalog, connected);
            }
        }
        Err(reason) => println!("NANO repository=failed {reason}"),
    }
    check(&mut platform);
    // Sin virtio-net, la primera tarjeta cargada que consiga dirección. No
    // sirve para descargar su propio controlador: va en el medio.
    let link = link.or_else(|| {
        core::mem::take(&mut platform.nics)
            .into_iter()
            .find_map(|card| leased(&platform, Box::new(Loaded(card))))
    });
    Started {
        disks: core::mem::take(&mut platform.disks)
            .into_iter()
            .map(|block| Box::new(setup::Owned(block)) as Box<dyn Disk>)
            .collect(),
        net: link.map(|(card, config)| {
            let clock = Box::new(move || arch::counter() / khz.max(1));
            Service::new(card, config, clock)
        }),
        programs,
    }
}
