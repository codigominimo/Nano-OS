//! Catálogo de módulos y macromódulos, leído de sus manifiestos.
//!
//! El mismo texto describe un archivo del repositorio y el catálogo publicado,
//! que es su concatenación tras la línea [`HEADER`] y va firmado:
//!
//! ```text
//! nano-catalog 1
//! [module]
//! name = httpd
//! version = 0.1.0
//! kind = service
//! arch = x86_64
//! abi = 4
//! depends = logger>=0.1.0
//! [macro]
//! name = server
//! modules = httpd
//! ```
//!
//! Los identificadores llevan delante el bus (`pci:8086:15be`,
//! `pci-class:01.08.02`). Un controlador dice además de quién es su hardware
//! (`vendor`), qué da (`capabilities`), qué no (`limits`), qué firmware pide
//! (`firmware`) y dónde se ha probado (`tested = x86_64:qemu aarch64:hw`).
//!
//! Los textos analizados se conservan en el heap hasta el apagado.

use crate::module::{self, Activation, Arch, Kind, Manifest, ResolveError, Version};
use crate::pci;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

pub const HEADER: &str = "nano-catalog 1";
/// Firma que sigue al texto del catálogo publicado.
pub const SIGNATURE_BYTES: usize = 64;

/// Lo que un manifiesto cuenta y el kernel no necesita para resolver.
#[derive(Debug, Default)]
pub struct Details {
    pub vendor: Option<&'static str>,
    pub firmware: Vec<&'static str>,
    pub capabilities: Vec<&'static str>,
    pub limits: Option<&'static str>,
    /// Arquitectura y dónde: `false` en máquina virtual, `true` en hardware.
    pub tested: Vec<(Arch, bool)>,
}

pub struct Item {
    pub manifest: &'static Manifest,
    pub details: Details,
    /// Versión de las llamadas al sistema o, en un controlador, de la interfaz
    /// de controladores; 0 si va enlazado en el kernel.
    pub abi: u16,
    /// Enlazado en el kernel: no hay paquete que instalar.
    pub builtin: bool,
}

pub struct Macro {
    pub name: &'static str,
    pub modules: Vec<&'static str>,
    /// Lo que se abre al arrancar: `console` o `desktop`. Sin ella, el perfil
    /// no decide.
    pub session: Option<&'static str>,
}

#[derive(Default)]
pub struct Catalog {
    pub items: Vec<Item>,
    pub macros: Vec<Macro>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Línea (desde 1) que no se entiende.
    Syntax(usize),
    /// A una sección le falta un campo obligatorio.
    Incomplete,
    Duplicate(&'static str),
    Unknown(&'static str),
    /// El módulo se construyó para otra versión del kernel.
    Abi(&'static str),
    Resolve(ResolveError),
}

fn keep(text: &str) -> &'static str {
    Box::leak(String::from(text).into_boxed_str())
}

fn keep_all<T>(values: Vec<T>) -> &'static [T] {
    Box::leak(values.into_boxed_slice())
}

fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|p| p.parse().ok());
    let version = Version(parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

fn arch(text: &str) -> Option<Arch> {
    match text {
        "x86_64" => Some(Arch::X86_64),
        "aarch64" => Some(Arch::Aarch64),
        "riscv64" => Some(Arch::Riscv64),
        _ => None,
    }
}

fn class(text: &str) -> Option<(u8, u8, u8)> {
    let mut parts = text.split('.').map(|p| u8::from_str_radix(p, 16).ok());
    let class = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(class)
}

fn hardware(text: &str) -> Option<(u16, u16)> {
    let (vendor, id) = text.split_once(':')?;
    let hex = |t| u16::from_str_radix(t, 16).ok();
    Some((hex(vendor)?, hex(id)?))
}

/// Campos de una sección.
#[derive(Default)]
struct Section<'a> {
    is_macro: bool,
    name: Option<&'a str>,
    version: Option<Version>,
    kind: Option<Kind>,
    archs: Vec<Arch>,
    abi: u16,
    depends: Vec<(&'static str, Version)>,
    hardware: Vec<(u16, u16)>,
    classes: Vec<(u8, u8, u8)>,
    modules: Vec<&'static str>,
    session: Option<&'static str>,
    packaged: bool,
    details: Details,
}

impl<'a> Section<'a> {
    fn set(&mut self, key: &str, value: &'a str) -> Option<()> {
        let words = || value.split_whitespace();
        match (self.is_macro, key) {
            (_, "name") => self.name = Some(value).filter(|v| plain(v)).or(None),
            (true, "modules") => {
                for word in words() {
                    plain(word).then(|| self.modules.push(keep(word)))?;
                }
            }
            (true, "session") => {
                self.session = Some(match value {
                    "console" => "console",
                    "desktop" => "desktop",
                    _ => return None,
                });
            }
            (false, "version") => self.version = Some(version(value)?),
            (false, "kind") => {
                self.kind = Some(match value {
                    "driver" => Kind::Driver,
                    "service" => Kind::Core,
                    _ => return None,
                });
            }
            (false, "arch") => {
                for word in words() {
                    self.archs.push(arch(word)?);
                }
            }
            (false, "abi") => self.abi = value.parse().ok()?,
            (false, "delivery") => {
                self.packaged = match value {
                    "package" => true,
                    "builtin" => false,
                    _ => return None,
                };
            }
            (false, "depends") => {
                for word in words() {
                    let (name, minimum) = word.split_once(">=")?;
                    plain(name).then_some(())?;
                    self.depends.push((keep(name), version(minimum)?));
                }
            }
            (false, "vendor") => self.details.vendor = Some(keep(value)),
            (false, "limits") => self.details.limits = Some(keep(value)),
            (false, "firmware") => self.details.firmware.extend(words().map(keep)),
            (false, "capabilities") => self.details.capabilities.extend(words().map(keep)),
            (false, "tested") => {
                for word in words() {
                    let (name, place) = word.split_once(':')?;
                    let real = match place {
                        "qemu" => false,
                        "hw" => true,
                        _ => return None,
                    };
                    self.details.tested.push((arch(name)?, real));
                }
            }
            (false, "class") => {
                for word in words() {
                    let word = word.strip_prefix("pci-class:").unwrap_or(word);
                    self.classes.push(class(word)?);
                }
            }
            (false, "hardware") => {
                for word in words() {
                    let word = word.strip_prefix("pci:").unwrap_or(word);
                    self.hardware.push(hardware(word)?);
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn finish(self, catalog: &mut Catalog) -> Result<(), Error> {
        let name = keep(self.name.ok_or(Error::Incomplete)?);
        if self.is_macro {
            // Un perfil sin módulos solo tiene sentido si abre algo.
            if self.modules.is_empty() && self.session.is_none() {
                return Err(Error::Incomplete);
            }
            if catalog.macros.iter().any(|m| m.name == name) {
                return Err(Error::Duplicate(name));
            }
            catalog.macros.push(Macro {
                name,
                modules: self.modules,
                session: self.session,
            });
            return Ok(());
        }
        let (Some(version), Some(kind)) = (self.version, self.kind) else {
            return Err(Error::Incomplete);
        };
        let driver = kind == Kind::Driver;
        // Todo lo que se distribuye declara para qué interfaz se construyó.
        if self.archs.is_empty() || ((!driver || self.packaged) && self.abi == 0) {
            return Err(Error::Incomplete);
        }
        // No se anuncia una prueba en una arquitectura que no se admite.
        if self
            .details
            .tested
            .iter()
            .any(|(a, _)| !self.archs.contains(a))
        {
            return Err(Error::Incomplete);
        }
        if catalog.items.iter().any(|i| i.manifest.name == name) {
            return Err(Error::Duplicate(name));
        }
        let manifest = Box::leak(Box::new(Manifest {
            name,
            version,
            archs: keep_all(self.archs),
            kind,
            activation: if self.hardware.is_empty() && self.classes.is_empty() {
                Activation::OnDependency
            } else {
                Activation::OnHardware
            },
            provides: &[],
            requires: &[],
            depends: keep_all(self.depends),
            conflicts: &[],
            hardware: keep_all(self.hardware),
            classes: keep_all(self.classes),
            ram_kib: 0,
        }));
        catalog.items.push(Item {
            manifest,
            details: self.details,
            abi: self.abi,
            builtin: driver && !self.packaged,
        });
        Ok(())
    }
}

/// Lee manifiestos; la línea [`HEADER`] es opcional.
pub fn parse(text: &str) -> Result<Catalog, Error> {
    let mut catalog = Catalog::default();
    let mut section: Option<Section> = None;
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        let syntax = Error::Syntax(number + 1);
        if line.is_empty() || line.starts_with('#') || (number == 0 && line == HEADER) {
            continue;
        }
        if line == "[module]" || line == "[macro]" {
            if let Some(done) = section.take() {
                done.finish(&mut catalog)?;
            }
            section = Some(Section {
                is_macro: line == "[macro]",
                ..Section::default()
            });
            continue;
        }
        let (Some(current), Some((key, value))) = (section.as_mut(), line.split_once('=')) else {
            return Err(syntax);
        };
        current.set(key.trim(), value.trim()).ok_or(syntax)?;
    }
    if let Some(done) = section {
        done.finish(&mut catalog)?;
    }
    Ok(catalog)
}

/// Separa el texto de un catálogo publicado de su firma.
pub fn split_signed(data: &[u8]) -> Option<(&[u8], &[u8; SIGNATURE_BYTES])> {
    let at = data.len().checked_sub(SIGNATURE_BYTES)?;
    let (text, signature) = data.split_at(at);
    Some((text, signature.first_chunk()?))
}

/// Lo que queda instalado tras añadir o quitar `names`. `None` si no cambia
/// nada o si se quita algo que no está. Sin ningún perfil queda `core`.
pub fn change<'a>(installed: &'a str, add: bool, names: &[&'a str]) -> Option<Vec<&'a str>> {
    let before: Vec<&str> = installed.split_whitespace().collect();
    let mut after = before.clone();
    if add {
        for &name in names {
            if !after.contains(&name) {
                after.push(name);
            }
        }
    } else {
        if names.iter().any(|name| !before.contains(name)) {
            return None;
        }
        after.retain(|name| !names.contains(name));
        if after.is_empty() {
            after.push("core");
        }
    }
    (after != before).then_some(after)
}

impl Catalog {
    fn index(&self, name: &str) -> Option<usize> {
        self.items.iter().position(|i| i.manifest.name == name)
    }

    /// Qué abrir al arrancar lo elegido. El escritorio gana a la consola.
    pub fn session(&self, selection: &[&str]) -> Option<&'static str> {
        let chosen = |m: &&Macro| selection.contains(&m.name);
        let mut found = self.macros.iter().filter(chosen).filter_map(|m| m.session);
        let first = found.next()?;
        Some(found.fold(first, |a, b| if b == "desktop" { b } else { a }))
    }

    /// Qué instalar: los controladores del hardware presente, lo elegido
    /// (macromódulos o módulos) y sus dependencias. Cada módulo una sola vez y
    /// después de aquellos de los que depende.
    pub fn plan(
        &self,
        selection: &[&str],
        devices: &[pci::Device],
        arch: Arch,
        abi: u16,
        driver_abi: u16,
    ) -> Result<Vec<&Item>, Error> {
        let manifests: Vec<&Manifest> = self.items.iter().map(|i| i.manifest).collect();
        let mut roots: Vec<usize> = (0..manifests.len())
            .filter(|&i| {
                manifests[i].kind == Kind::Driver
                    && manifests[i].archs.contains(&arch)
                    && devices.iter().any(|d| manifests[i].drives(d))
            })
            .collect();
        for &name in selection {
            if let Some(found) = self.macros.iter().find(|m| m.name == name) {
                for module in &found.modules {
                    roots.push(self.index(module).ok_or(Error::Unknown(module))?);
                }
            } else {
                roots.push(self.index(name).ok_or_else(|| Error::Unknown(keep(name)))?);
            }
        }
        let mut plan = Vec::new();
        for root in roots {
            module::resolve(&manifests, arch, root, &mut plan).map_err(Error::Resolve)?;
        }
        plan.into_iter()
            .map(|i| {
                let item = &self.items[i];
                let expected = match item.manifest.kind {
                    Kind::Driver => driver_abi,
                    Kind::Core => abi,
                };
                if item.abi != 0 && item.abi != expected {
                    return Err(Error::Abi(item.manifest.name));
                }
                Ok(item)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_choose_the_session() {
        let text = "[macro]
name = core
session = console
[macro]
name = desktop
modules = desktop
session = desktop
[macro]
name = monitor
modules = beacon";
        let catalog = parse(text).unwrap();
        assert_eq!(catalog.session(&["core"]), Some("console"));
        assert_eq!(catalog.session(&["desktop", "core"]), Some("desktop"));
        assert_eq!(catalog.session(&["monitor"]), None);
        assert!(matches!(parse("[macro]\nname = x"), Err(Error::Incomplete)));
    }

    const TEXT: &str = "nano-catalog 1
# comentario
[module]
name = logger
version = 0.1.0
kind = service
arch = x86_64
abi = 4

[module]
name = httpd
version = 0.1.0
kind = service
arch = x86_64
abi = 4
depends = logger>=0.1.0

[module]
name = beacon
version = 0.1.0
kind = service
arch = x86_64
abi = 4
depends = logger>=0.1.0

[module]
name = bus
version = 1.0.0
kind = driver
arch = x86_64

[module]
name = card
version = 1.0.0
kind = driver
arch = x86_64
depends = bus>=1.0.0
hardware = 1af4:1041

[macro]
name = server
modules = httpd
";

    fn names(catalog: &Catalog, selection: &[&str], devices: &[pci::Device]) -> Vec<&'static str> {
        let plan = catalog
            .plan(selection, devices, Arch::X86_64, 4, 1)
            .unwrap();
        plan.iter().map(|i| i.manifest.name).collect()
    }

    const CARD: pci::Device = pci::Device {
        bus: 0,
        device: 0,
        function: 0,
        vendor: 0x1af4,
        id: 0x1041,
        class: 0,
        subclass: 0,
        interface: 0,
    };

    #[test]
    fn shares_dependencies_and_picks_drivers_by_hardware() {
        let catalog = parse(TEXT).unwrap();
        assert_eq!(
            names(&catalog, &["server", "beacon"], &[]),
            ["logger", "httpd", "beacon"]
        );
        assert_eq!(
            names(&catalog, &["server"], &[CARD]),
            ["bus", "card", "logger", "httpd"]
        );
        assert!(names(&catalog, &[], &[]).is_empty());
    }

    #[test]
    fn rejects_unknown_names_other_abi_and_bad_text() {
        let catalog = parse(TEXT).unwrap();
        let plan = |s: &[&str], abi| catalog.plan(s, &[], Arch::X86_64, abi, 1).err();
        assert_eq!(plan(&["nada"], 4), Some(Error::Unknown("nada")));
        assert_eq!(plan(&["server"], 5), Some(Error::Abi("logger")));
        assert_eq!(
            catalog.plan(&["server"], &[], Arch::Riscv64, 4, 1).err(),
            Some(Error::Resolve(ResolveError::Arch("httpd")))
        );
        assert_eq!(
            parse("[module]\nname = x\ncolor = azul").err(),
            Some(Error::Syntax(3))
        );
        assert_eq!(parse("[module]\nname = x").err(), Some(Error::Incomplete));
        assert_eq!(parse("name = x").err(), Some(Error::Syntax(1)));
        let twice = "[macro]\nname = a\nmodules = b\n[macro]\nname = a\nmodules = b";
        assert_eq!(parse(twice).err(), Some(Error::Duplicate("a")));
    }

    #[test]
    fn separates_the_signature() {
        assert!(split_signed(&[0; 63]).is_none());
        let data = [1; 70];
        assert_eq!(split_signed(&data).unwrap().0.len(), 6);
    }

    #[test]
    fn adds_and_removes_profiles() {
        let new = |add, names: &[&'static str]| change("server desktop", add, names);
        assert_eq!(new(true, &["ai"]), Some(vec!["server", "desktop", "ai"]));
        assert_eq!(new(true, &["server"]), None);
        assert_eq!(new(false, &["desktop"]), Some(vec!["server"]));
        assert_eq!(new(false, &["desktop", "server"]), Some(vec!["core"]));
        assert_eq!(new(false, &["ai"]), None);
    }
}
