//! Instalador interactivo: lo que arranca el medio de instalación.

use crate::console::Console;
use crate::cpu::rdtsc;
use crate::loader::Loader;
use crate::modules;
use crate::modules::Platform;
use crate::packages::{self, Contents, Failure, MODEL_MODULE};
use crate::paging::Paging;
use crate::serial::Serial;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use nano_abi::{style, tr};
use nano_kernel::catalog::{self, Catalog, Item};
use nano_kernel::fat;
use nano_kernel::install::{ASK_FORMAT, Disk, Format, InstallError, SECTOR};
use nano_kernel::memory::{FrameAllocator, MemoryRegion};
use nano_kernel::module::Kind;
use nano_kernel::net::Nic;
use nano_kernel::net_client::Endpoint;
use nano_kernel::{entropy, https};

/// Clave TLS del repositorio, fijada al compilar.
const REPO_KEY: Option<&str> = option_env!("NANO_REPO_KEY");

#[target_feature(enable = "rdrand")]
fn rdrand() -> Option<u64> {
    let mut value = 0;
    (core::arch::x86_64::_rdrand64_step(&mut value) == 1).then_some(value)
}

/// Mezcla RDRAND en la aleatoriedad, si el procesador lo tiene.
pub(crate) fn seed_from_cpu() {
    if core::arch::x86_64::__cpuid(1).ecx & (1 << 30) == 0 {
        return;
    }
    let mut data = [0; 32];
    for chunk in data.as_chunks_mut::<8>().0 {
        // SAFETY: CPUID dice que la instrucción existe.
        let Some(value) = (unsafe { rdrand() }) else {
            return;
        };
        *chunk = value.to_le_bytes();
    }
    entropy::add(&data);
}
use nano_kernel::net_client::FetchError;
use nano_kernel::netcfg::{self, Config};
use nano_kernel::package::Package;
use nano_kernel::pci;

/// Paquetes reunidos para el disco; FAT12 no admite mucho más.
const BUNDLE_BYTES: usize = 1536 * 1024;
/// Espacio inicial para recibir una respuesta HTTP; al actualizar crece hasta
/// que quepa lo publicado.
const RESPONSE_BYTES: usize = 1024 * 1024;
const CATALOG_BYTES: usize = 32 * 1024;
/// Respuesta HTTP con un controlador; cabe en el heap.
const DRIVER_BYTES: usize = 64 * 1024;

pub struct Installer<'a> {
    pub console: Console,
    /// Se saca mientras se usa junto con el resto del instalador.
    pub frames: Option<&'a mut FrameAllocator<'static>>,
    pub disks: &'a mut Vec<Box<dyn Disk>>,
    pub paging: &'a mut Paging,
    pub regions: &'static [MemoryRegion],
    pub loader: Loader,
    /// Paquetes de los controladores de este equipo, para el disco.
    pub drivers: Vec<u8>,
    pub medium_drivers: Option<&'a [u8]>,
    pub nic: Option<Box<dyn Nic>>,
    /// Lo que dio DHCP.
    pub network: Option<Config>,
    pub devices: &'a [pci::Device],
    pub efi: &'a [u8],
    /// Cargador que arranca el sistema instalado.
    pub boot: Option<&'a [u8]>,
    /// Paquetes y catálogo que trae el medio, si los trae.
    pub bundle: Option<&'a [u8]>,
    pub catalog: Option<&'a [u8]>,
    /// `nombre:puerto` o `dirección:puerto` del repositorio.
    pub repository: &'a [u8],
    pub tsc_khz: u64,
    /// Cada conexión usa un puerto distinto.
    pub connections: u16,
}

fn ipv4(text: &str) -> Option<[u8; 4]> {
    let mut parts = text.split('.').map(|p| p.parse::<u8>().ok());
    let mut address = [0; 4];
    for byte in &mut address {
        *byte = parts.next()??;
    }
    parts.next().is_none().then_some(address)
}
macro_rules! say {
    ($console:expr, $($text:tt)*) => {
        let _ = writeln!($console, $($text)*);
    };
}

/// Una línea técnica: al puerto serie y al registro, no a la pantalla.
macro_rules! note {
    ($($text:tt)*) => {
        let _ = writeln!(Serial, $($text)*);
    };
}

impl Installer<'_> {
    fn ask(&mut self, question: &str) -> String {
        let _ = write!(self.console, "{}{question}{} ", style::BOLD, style::RESET);
        String::from(self.console.line().trim())
    }

    /// Descarga `path` a `out` y devuelve la longitud del cuerpo, al principio.
    fn download(&mut self, path: &str, out: &mut [u8]) -> Result<usize, Failure> {
        let (host, port) = core::str::from_utf8(self.repository)
            .ok()
            .and_then(|text| text.trim().split_once(':'))
            .ok_or(Failure::NoRepository)?;
        let port = port.parse().map_err(|_| Failure::NoRepository)?;
        let network = self.network.ok_or(Failure::NoNetwork)?;
        let nic = self.nic.as_mut().ok_or(Failure::NoNetwork)?;
        let khz = self.tsc_khz.max(1);
        let mut clock = || rdtsc() / khz;
        let server = match ipv4(host) {
            Some(address) => address,
            None => netcfg::resolve(nic.as_mut(), &network, host, rdtsc() as u16, &mut clock)
                .map_err(Failure::Resolve)?,
        };
        let to = Endpoint {
            network,
            server,
            port,
        };
        self.connections = self.connections.wrapping_add(1);
        let local_port = 49152 + (rdtsc() as u16 % 8000) + self.connections;
        say!(
            self.console,
            "{} {path}...",
            tr!("Downloading", "Descargando")
        );
        seed_from_cpu();
        let pin = REPO_KEY.and_then(https::pin).ok_or(Failure::NoRepository)?;
        let body = https::get(nic.as_mut(), &to, local_port, path, out, &mut clock, &pin)
            .map_err(Failure::Network)?;
        let length = body.len();
        out.copy_within(body, 0);
        Ok(length)
    }

    /// El catálogo del medio o, si no trae, el del repositorio.
    fn load_catalog(&mut self) -> Result<(Vec<u8>, Catalog), Failure> {
        let data = match self.catalog {
            Some(data) => data.to_vec(),
            None => {
                let mut response = alloc::vec![0; CATALOG_BYTES];
                let length = self.download("/catalog", &mut response)?;
                response.truncate(length);
                response
            }
        };
        let catalog = packages::catalog(&data)?;
        Ok((data, catalog))
    }

    fn describe(&mut self) {
        let title = tr!("== Nano OS installer ==", "== Instalador de Nano OS ==");
        say!(self.console, "\n{}{title}{}\n", style::BLUE, style::RESET);
        say!(
            self.console,
            "{} {}: x86_64",
            style::INFO,
            tr!("Architecture", "Arquitectura")
        );
        say!(
            self.console,
            "{} {}: {}",
            style::INFO,
            tr!("PCI devices", "Dispositivos PCI"),
            self.devices
                .iter()
                .filter(|d| d.bus != nano_driver::USB_BUS)
                .count()
        );
        // Con estos números se sabe qué controlador falta.
        for device in self.devices {
            if device.bus != nano_driver::USB_BUS && matches!(device.class, 0x01 | 0x02 | 0x0C) {
                say!(
                    self.console,
                    "{}       {:04x}:{:04x} clase {:02x}.{:02x}.{:02x}{}",
                    style::DIM,
                    device.vendor,
                    device.id,
                    device.class,
                    device.subclass,
                    device.interface,
                    style::RESET
                );
            }
        }
        match &self.nic {
            Some(nic) => {
                let [a, b, c, d, e, f] = nic.mac();
                say!(
                    self.console,
                    "{} {}: {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}",
                    style::OK,
                    tr!("Network", "Red")
                );
                match self.network {
                    Some(Config {
                        ip: [a, b, c, d], ..
                    }) => {
                        say!(self.console, "{} IP {a}.{b}.{c}.{d} (DHCP)", style::OK);
                    }
                    None => {
                        say!(
                            self.console,
                            "{} {}",
                            style::WARN,
                            tr!(
                                "No DHCP answer: nothing can be downloaded.",
                                "Sin respuesta DHCP: no se puede descargar."
                            )
                        );
                    }
                }
            }
            None => {
                say!(
                    self.console,
                    "{} {}",
                    style::WARN,
                    tr!(
                        "Network: no compatible adapter.",
                        "Red: no hay ningún adaptador compatible."
                    )
                );
            }
        }
    }

    /// El formato de la partición de datos; Enter, exFAT.
    fn format(&mut self) -> Format {
        loop {
            let answer = self.ask(tr!(
                "Data partition format: 1 exFAT (default), 2 FAT32, 3 NTFS, 4 ext4:",
                "Formato de la partición de datos: 1 exFAT (por defecto), 2 FAT32, 3 NTFS, 4 ext4:"
            ));
            match answer.as_str() {
                "" | "1" => return Format::Exfat,
                "2" => return Format::Fat32,
                "3" => return Format::Ntfs,
                "4" => return Format::Ext4,
                _ => {}
            }
        }
    }

    fn list_disks(&mut self) {
        for (index, disk) in self.disks.iter().enumerate() {
            let mib = disk.sectors() * SECTOR as u64 / (1 << 20);
            let name = tr!("Disk", "Disco");
            say!(self.console, "{} {name} {index}: {mib} MiB", style::OK);
        }
        for (index, disk) in self.disks.iter_mut().enumerate() {
            if nano_kernel::files::holds_live(disk.as_mut()) {
                say!(
                    self.console,
                    "{} {} {index} {}",
                    style::WARN,
                    tr!("Disk", "Disco"),
                    tr!("is the live medium.", "es el medio live.")
                );
            }
        }
        if self.disks.is_empty() {
            say!(
                self.console,
                "{} {}",
                style::ERROR,
                tr!(
                    "No compatible disk found.",
                    "No se ha detectado ningún disco compatible."
                )
            );
        }
    }

    /// Consigue (del medio o del repositorio) y carga los controladores que
    /// pide este equipo.
    fn drivers(&mut self, catalog: &Catalog) -> Result<(), Failure> {
        let wanted: Vec<&Item> = packages::plan(catalog, &[], self.devices)?
            .into_iter()
            .filter(|i| !i.builtin && i.manifest.kind == Kind::Driver)
            .collect();
        let local = match self.medium_drivers {
            Some(data) => packages::all_signed(data)?,
            None => Vec::new(),
        };
        let mut bundle = Vec::new();
        for item in wanted {
            let (name, version) = (item.manifest.name, item.manifest.version);
            let fits = |p: &Package| p.driver && p.name == name && p.version == version;
            match local.iter().find(|p| fits(p)) {
                Some(package) => bundle.extend_from_slice(package.raw),
                None => {
                    let mut response = alloc::vec![0; DRIVER_BYTES];
                    let size = self.download(&format!("/{name}.npk"), &mut response)?;
                    let found = packages::all_signed(&response[..size])?;
                    match &found[..] {
                        [one] if fits(one) => bundle.extend_from_slice(one.raw),
                        _ => return Err(Failure::WrongPackage),
                    }
                }
            }
        }
        let frames = self.frames.as_deref_mut().ok_or(Failure::NoMemory)?;
        let mut platform = Platform {
            disks: self.disks,
            nics: &mut Vec::new(),
            frames,
            paging: self.paging,
            regions: self.regions,
            tsc_khz: self.tsc_khz,
            grant: None,
        };
        self.loader
            .load_bundle(&mut platform, &bundle, self.devices);
        self.drivers = bundle;
        Ok(())
    }

    fn offer(&mut self, catalog: &Catalog) {
        say!(
            self.console,
            "\n{}{}{}",
            style::BOLD,
            tr!("Macromodules:", "Macromódulos:"),
            style::RESET
        );
        for found in &catalog.macros {
            say!(
                self.console,
                "  {}: {}",
                found.name,
                found.modules.join(" ")
            );
        }
        let single: Vec<&str> = catalog
            .items
            .iter()
            .filter(|i| i.manifest.kind != Kind::Driver)
            .map(|i| i.manifest.name)
            .collect();
        say!(
            self.console,
            "{}: {}",
            tr!("Modules", "Módulos"),
            single.join(" ")
        );
    }

    /// Copia en `bundle` los paquetes pedidos, del medio o del repositorio, y
    /// devuelve lo que ocupan.
    fn gather(
        &mut self,
        wanted: &[&Item],
        bundle: &mut [u8],
        response: &mut [u8],
    ) -> Result<usize, Failure> {
        let local = match self.bundle {
            Some(data) => packages::all_signed(data)?,
            None => Vec::new(),
        };
        let mut length = 0;
        for item in wanted {
            let (name, version) = (item.manifest.name, item.manifest.version);
            let fits = |p: &&Package| p.name == name && p.version == version;
            let raw = match local.iter().find(fits) {
                Some(package) => package.raw,
                None => {
                    let size = self.download(&format!("/{name}.npk"), response)?;
                    // Exactamente el paquete pedido y con firma válida.
                    let found = packages::all_signed(&response[..size])?;
                    match &found[..] {
                        [one] if fits(&one) => &response[..size],
                        _ => return Err(Failure::WrongPackage),
                    }
                }
            };
            bundle
                .get_mut(length..length + raw.len())
                .ok_or(Failure::TooBig)?
                .copy_from_slice(raw);
            length += raw.len();
            note!("NANO install.package name={name}");
            say!(self.console, "{} {name}", style::OK);
        }
        Ok(length)
    }

    /// Lleva un disco instalado a las versiones del repositorio y conserva lo
    /// que se eligió. El kernel solo cambia si se puede volver atrás. Con
    /// `change` se añaden o quitan perfiles y el kernel se conserva.
    /// `Ok(false)` si no había nada que hacer.
    fn update(
        &mut self,
        catalog: &[u8],
        parsed: &Catalog,
        change: Option<(bool, &[&str])>,
    ) -> Result<bool, Failure> {
        let (disk, system) = packages::find_installed(self.disks)?;
        let question = format!(
            "{} {} {disk}. {}",
            style::WARN,
            tr!("Updating disk", "Se actualizará el disco"),
            tr!(
                "Do not power off while it writes. Type YES to continue:",
                "No apagues mientras escribe. Escribe SI para continuar:"
            )
        );
        if !self.ask(&question).eq_ignore_ascii_case(tr!("yes", "si")) {
            say!(
                self.console,
                "{}",
                tr!("Nothing has been written.", "No se ha escrito nada.")
            );
            return Ok(false);
        }
        let frames = self.frames.take().ok_or(Failure::NoMemory)?;
        // Fuera de la lista mientras se descarga con el resto del instalador.
        let mut target = self.disks.remove(disk);
        let trial = nano_kernel::install::can_stage(target.as_mut());
        let mut room = RESPONSE_BYTES;
        let result = loop {
            let result =
                packages::with_partition(frames, target.as_mut(), system, |frames, to, old| {
                    packages::with_memory(frames, BUNDLE_BYTES + 2 * room, |frames, arena| {
                        let (bundle, rest) = arena.split_at_mut(BUNDLE_BYTES);
                        let (response, published) = rest.split_at_mut(room);
                        let file = |name| fat::read(old, name).unwrap_or_default();
                        let efi = fat::read(old, b"BOOTX64 EFI").ok_or(Failure::NotInstalled)?;
                        let chosen = core::str::from_utf8(file(packages::PROFILES))
                            .map_err(|_| Failure::UnknownProfile)?;
                        let mut selection: Vec<&str> = chosen.split_whitespace().collect();
                        if let Some((add, names)) = change {
                            match catalog::change(chosen, add, names) {
                                Some(after) => selection = after,
                                None => return Ok(0),
                            }
                        }
                        if selection.is_empty() {
                            return Err(Failure::UnknownProfile);
                        }
                        let wanted: Vec<&Item> = packages::plan(parsed, &selection, self.devices)?
                            .into_iter()
                            .filter(|i| !i.builtin && i.manifest.kind != Kind::Driver)
                            .collect();
                        let length = self.gather(&wanted, bundle, response)?;
                        let bundle = &bundle[..length];

                        let mut new = packages::all_signed(bundle)?;
                        new.extend(packages::all_signed(&self.drivers)?);
                        for set in [packages::PACKAGES, packages::DRIVERS] {
                            for had in packages::all_signed(file(set))? {
                                let older = new.iter().any(|p| {
                                    p.name == had.name
                                        && p.driver == had.driver
                                        && p.version < had.version
                                });
                                if older {
                                    return Err(Failure::Downgrade);
                                }
                            }
                        }
                        let had = packages::read_version(file(packages::KERNEL));
                        // El kernel instalado ha de entender los paquetes nuevos.
                        if change.is_some()
                            && packages::version_bytes(had) != packages::own_version()
                        {
                            return Err(Failure::NewerMedium);
                        }
                        let (version, kernel) = if trial && change.is_none() {
                            let size = self.download("/kernel.npk", published)?;
                            let (version, kernel) = packages::kernel(&published[..size])?;
                            if version < had {
                                return Err(Failure::Downgrade);
                            }
                            (version, kernel)
                        } else {
                            (had, efi)
                        };
                        if selection.join(" ") == chosen
                            && bundle == file(packages::PACKAGES)
                            && kernel == efi
                            && version == had
                            && self.drivers == file(packages::DRIVERS)
                            && catalog == file(packages::CATALOG)
                        {
                            return Ok(0);
                        }
                        let needs_model = wanted.iter().any(|i| i.manifest.name == MODEL_MODULE);
                        let model = match fat::read(old, packages::MODEL) {
                            _ if !needs_model => &[][..],
                            Some(model) => model,
                            None => packages::model().ok_or(Failure::MissingModel)?,
                        };
                        let contents = Contents {
                            bundle,
                            catalog,
                            profiles: selection.join(" ").into_bytes(),
                            session: parsed.session(&selection).unwrap_or_default(),
                            model,
                            drivers: &self.drivers,
                            kernel: packages::version_bytes(version),
                        };
                        packages::update_disk(frames, to, kernel, &contents)?;
                        Ok(1)
                    })
                });
            // Algo no cupo: se repite con el doble. El tope es la memoria.
            match result {
                Err(Failure::Network(FetchError::TooLarge)) => room *= 2,
                other => break other,
            }
        };
        self.disks.insert(disk, target);
        self.frames = Some(frames);
        if result? == 0 {
            say!(
                self.console,
                "{}",
                tr!("Nothing to change.", "Nada que cambiar.")
            );
            note!("NANO update=unchanged disk={disk}");
            return Ok(false);
        }
        say!(
            self.console,
            "{} {}",
            style::OK,
            tr!(
                "It will be tried on the next boot.",
                "Se probará en el siguiente arranque."
            )
        );
        let done = if change.is_some() { "change" } else { "update" };
        note!("NANO {done}=ok disk={disk}");
        Ok(true)
    }

    /// Reúne los paquetes del plan (del medio o descargados) y los instala.
    fn install(
        &mut self,
        plan: &[&Item],
        catalog: &[u8],
        (selection, session): (&[&str], &'static str),
        disk: usize,
        (format, erase): (Format, bool),
    ) -> Result<(), Failure> {
        let wanted: Vec<&Item> = plan
            .iter()
            .copied()
            .filter(|i| !i.builtin && i.manifest.kind != Kind::Driver)
            .collect();
        let model = if wanted.iter().any(|i| i.manifest.name == MODEL_MODULE) {
            Some(packages::model().ok_or(Failure::MissingModel)?)
        } else {
            None
        };
        let frames = self.frames.take().ok_or(Failure::NoMemory)?;
        let result =
            packages::with_memory(frames, BUNDLE_BYTES + RESPONSE_BYTES, |frames, arena| {
                let (bundle, response) = arena.split_at_mut(BUNDLE_BYTES);
                let length = self.gather(&wanted, bundle, response)?;
                let contents = Contents {
                    bundle: &bundle[..length],
                    catalog,
                    profiles: selection.join(" ").into_bytes(),
                    session,
                    model: model.unwrap_or_default(),
                    drivers: &self.drivers,
                    kernel: packages::own_version(),
                };
                let disk = self.disks.get_mut(disk).ok_or(Failure::NoDisk)?;
                // Se borra con todo ya descargado, justo antes de escribir.
                if erase {
                    nano_kernel::install::wipe(disk.as_mut()).map_err(Failure::Disk)?;
                }
                packages::write_disk(
                    frames,
                    disk.as_mut(),
                    self.efi,
                    self.boot,
                    &contents,
                    format,
                )?;
                Ok(0)
            });
        self.frames = Some(frames);
        result.map(drop)
    }

    /// Una vuelta completa de preguntas. `Ok(true)` si se instaló.
    fn attempt(&mut self) -> Result<bool, Failure> {
        let (data, catalog) = self.load_catalog()?;
        self.drivers(&catalog)?;
        self.list_disks();
        self.offer(&catalog);
        // Se repite aquí lo del USB: arriba ya no se ve.
        for note in crate::modules::usb_input::notes() {
            say!(self.console, "{note}");
        }
        let line = self.ask(tr!(
            "\nWhat to install (names separated by spaces; or update, add NAMES, remove NAMES):",
            "\nQué instalar (nombres separados por espacios; o actualizar, anadir NOMBRES, quitar NOMBRES):"
        ));
        if line.eq_ignore_ascii_case(tr!("update", "actualizar")) {
            return self.update(&data, &catalog, None);
        }
        let mut selection: Vec<&str> = line.split_whitespace().collect();
        let adds = |word: &str| word.eq_ignore_ascii_case(tr!("add", "anadir"));
        let removes = |word: &str| word.eq_ignore_ascii_case(tr!("remove", "quitar"));
        if let Some(&word) = selection.first()
            && (adds(word) || removes(word))
        {
            selection.remove(0);
            return self.update(&data, &catalog, Some((adds(word), &selection)));
        }
        if selection.is_empty() {
            return Ok(false);
        }
        let plan = packages::plan(&catalog, &selection, self.devices)?;

        say!(self.console, "\n{}Plan:{}", style::BOLD, style::RESET);
        for item in &plan {
            let name = item.manifest.name;
            if item.builtin {
                if !modules::has(item.manifest) {
                    return Err(Failure::MissingDriver);
                }
                say!(
                    self.console,
                    "  {} {name} ({})",
                    tr!("driver", "controlador"),
                    tr!("included in the ISO", "incluido en la ISO")
                );
            } else if item.manifest.kind == Kind::Driver {
                say!(
                    self.console,
                    "  {} {name} ({})",
                    tr!("driver", "controlador"),
                    match self.medium_drivers {
                        Some(_) => tr!("from the medium", "del medio"),
                        None => tr!("from the repository", "del repositorio"),
                    }
                );
            } else {
                say!(self.console, "  {} {name}", tr!("module", "módulo"));
            }
        }

        let answer = self.ask(tr!("Target disk (number):", "Disco de destino (número):"));
        let disk = answer
            .parse()
            .ok()
            .filter(|&d| d < self.disks.len())
            .ok_or(Failure::NoDisk)?;
        let target: &mut Box<dyn Disk> = &mut self.disks[disk];
        // Instalar encima borraría lo que se está usando para instalar.
        if nano_kernel::files::holds_live(target.as_mut()) {
            return Err(Failure::NoDisk);
        }
        let sectors = target.sectors();
        let erase = nano_kernel::install::check(target.as_mut(), 0) == Err(InstallError::NotEmpty);
        let format = match sectors >= ASK_FORMAT {
            true => self.format(),
            false => Format::default(),
        };
        let (question, expected) = if erase {
            (
                format!(
                    "{} {} {disk} {}",
                    style::WARN,
                    tr!("Disk", "El disco"),
                    tr!(
                        "has data and ALL of it will be lost. Type ERASE to continue:",
                        "tiene datos y se perderán TODOS. Escribe BORRAR para continuar:"
                    )
                ),
                tr!("erase", "borrar"),
            )
        } else {
            (
                format!(
                    "{} {disk}. {}",
                    tr!("Writing to disk", "Se escribirá en el disco"),
                    tr!("Type YES to continue:", "Escribe SI para continuar:")
                ),
                tr!("yes", "si"),
            )
        };
        if !self.ask(&question).eq_ignore_ascii_case(expected) {
            if erase {
                return Err(Failure::Disk(InstallError::NotEmpty));
            }
            say!(
                self.console,
                "{}",
                tr!("Nothing has been written.", "No se ha escrito nada.")
            );
            return Ok(false);
        }
        let session = catalog.session(&selection).unwrap_or_default();
        let how = (format, erase);
        let text = tr!("Installing on disk", "Instalando en el disco");
        say!(self.console, "{} {text} {disk}...", style::INFO);
        self.install(&plan, &data, (&selection, session), disk, how)?;
        let text = tr!("Installation complete.", "Instalaci\u{f3}n terminada.");
        say!(self.console, "{} {text}", style::OK);
        note!("NANO install=ok disk={disk}");
        Ok(true)
    }

    pub fn run(mut self) -> ! {
        self.describe();
        loop {
            match self.attempt() {
                Ok(true) => break,
                Ok(false) => {}
                Err(failure) => {
                    note!("NANO install=failed {failure:?}");
                    let text = tr!("Installation failed:", "La instalaci\u{f3}n ha fallado:");
                    say!(self.console, "{} {text} {failure:?}", style::ERROR);
                    self.ask(tr!(
                        "Press Enter to try again.",
                        "Pulsa Enter para volver a intentarlo."
                    ));
                }
            }
        }
        self.ask(tr!(
            "Remove the installation medium and press Enter to reboot.",
            "Retira el medio de instalación y pulsa Enter para reiniciar."
        ));
        note!("NANO reboot");
        crate::cpu::reboot();
    }
}
