//! Manifiestos, resolución de dependencias y activación de módulos.
//!
//! Un módulo está instalado si figura en el catálogo, cargado cuando tiene una
//! instancia y activo cuando su arranque tuvo éxito. De momento todos se
//! enlazan estáticamente: su código ocupa la imagen aunque no se carguen.

use crate::pci;
use alloc::boxed::Box;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u16, pub u16, pub u16);

impl Version {
    /// Misma versión mayor y no anterior a `minimum`.
    fn satisfies(self, minimum: Version) -> bool {
        self.0 == minimum.0 && self >= minimum
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
    Riscv64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Driver,
    Core,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    /// Cuando hay un dispositivo de su lista `hardware`.
    OnHardware,
    /// Solo si otro módulo lo necesita.
    OnDependency,
}

/// Interfaz con versión mayor: un cambio incompatible la incrementa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    pub name: &'static str,
    pub version: u16,
}

#[derive(Debug)]
pub struct Manifest {
    pub name: &'static str,
    pub version: Version,
    pub archs: &'static [Arch],
    pub kind: Kind,
    pub activation: Activation,
    pub provides: &'static [Capability],
    pub requires: &'static [Capability],
    /// Módulos concretos, con su versión mínima.
    pub depends: &'static [(&'static str, Version)],
    pub conflicts: &'static [&'static str],
    /// Identificadores PCI (fabricante, dispositivo).
    pub hardware: &'static [(u16, u16)],
    /// Clases PCI (clase, subclase, interfaz), para estándares como AHCI.
    pub classes: &'static [(u8, u8, u8)],
    /// RAM máxima que declara usar.
    pub ram_kib: u32,
}

impl Manifest {
    pub fn drives(&self, device: &pci::Device) -> bool {
        let class = (device.class, device.subclass, device.interface);
        self.hardware.contains(&(device.vendor, device.id)) || self.classes.contains(&class)
    }

    fn clashes(&self, other: &Manifest) -> bool {
        self.name == other.name
            || self.conflicts.contains(&other.name)
            || other.conflicts.contains(&self.name)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// Nada disponible cubre ese módulo o capacidad.
    Missing(&'static str),
    /// Varios módulos distintos ofrecen la capacidad y ninguno está elegido.
    Ambiguous(&'static str),
    Conflict(&'static str, &'static str),
    Cycle(&'static str),
    Arch(&'static str),
}

struct Resolver<'a> {
    catalog: &'a [&'a Manifest],
    arch: Arch,
    plan: &'a mut Vec<usize>,
    visiting: Vec<usize>,
}

impl Resolver<'_> {
    /// La versión más alta entre los candidatos que cumplen.
    fn best(&self, wanted: impl Fn(&Manifest) -> bool) -> Vec<usize> {
        let mut found: Vec<usize> = (0..self.catalog.len())
            .filter(|&i| self.catalog[i].archs.contains(&self.arch) && wanted(self.catalog[i]))
            .collect();
        found.sort_by_key(|&i| core::cmp::Reverse(self.catalog[i].version));
        found
    }

    fn visit(&mut self, index: usize) -> Result<(), ResolveError> {
        let manifest = self.catalog[index];
        if self.plan.contains(&index) {
            return Ok(());
        }
        if self.visiting.contains(&index) {
            return Err(ResolveError::Cycle(manifest.name));
        }
        if !manifest.archs.contains(&self.arch) {
            return Err(ResolveError::Arch(manifest.name));
        }
        let clash = self
            .plan
            .iter()
            .chain(&self.visiting)
            .find(|&&other| manifest.clashes(self.catalog[other]));
        if let Some(&other) = clash {
            return Err(ResolveError::Conflict(
                manifest.name,
                self.catalog[other].name,
            ));
        }

        self.visiting.push(index);
        for &(name, minimum) in manifest.depends {
            let fits = |m: &Manifest| m.name == name && m.version.satisfies(minimum);
            let chosen = self
                .plan
                .iter()
                .copied()
                .find(|&i| fits(self.catalog[i]))
                .or_else(|| self.best(fits).first().copied())
                .ok_or(ResolveError::Missing(name))?;
            self.visit(chosen)?;
        }
        for &needed in manifest.requires {
            let offers = |i: &usize| self.catalog[*i].provides.contains(&needed);
            if self.plan.iter().any(offers) {
                continue;
            }
            let providers = self.best(|m| m.provides.contains(&needed));
            let &chosen = providers
                .first()
                .ok_or(ResolveError::Missing(needed.name))?;
            if providers
                .iter()
                .any(|&i| self.catalog[i].name != self.catalog[chosen].name)
            {
                return Err(ResolveError::Ambiguous(needed.name));
            }
            self.visit(chosen)?;
        }
        self.visiting.pop();
        self.plan.push(index);
        Ok(())
    }
}

/// Añade a `plan` el módulo `root` y lo que necesita, dependencias primero.
/// Si falla, `plan` no cambia.
pub fn resolve(
    catalog: &[&Manifest],
    arch: Arch,
    root: usize,
    plan: &mut Vec<usize>,
) -> Result<(), ResolveError> {
    let before = plan.len();
    let result = Resolver {
        catalog,
        arch,
        plan: &mut *plan,
        visiting: Vec::new(),
    }
    .visit(root);
    if result.is_err() {
        plan.truncate(before);
    }
    result
}

/// Código de un módulo. `C` es lo que la plataforma le presta para arrancar.
pub trait Module<C> {
    /// Recibe los dispositivos de su lista `hardware` que están presentes.
    fn start(&mut self, context: &mut C, devices: &[pci::Device]) -> Result<(), &'static str>;
}

/// Un módulo instalado.
pub struct Entry<C> {
    pub manifest: &'static Manifest,
    pub load: fn() -> Box<dyn Module<C>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Resolve(ResolveError),
    /// Falló un módulo del que depende.
    Dependency(&'static str),
    Start(&'static str),
}

pub enum Event<'a> {
    Starting,
    Active,
    Failed(&'a Failure),
}

pub struct Loaded<C> {
    pub manifest: &'static Manifest,
    pub active: bool,
    /// Se conserva mientras el módulo esté cargado.
    pub instance: Box<dyn Module<C>>,
}

/// Carga y activa lo que el hardware presente necesita. Un fallo afecta solo al
/// módulo y a quienes dependen de él.
pub fn start<C>(
    catalog: &[Entry<C>],
    arch: Arch,
    devices: &[pci::Device],
    context: &mut C,
    mut observe: impl FnMut(&mut C, &'static Manifest, Event),
) -> Vec<Loaded<C>> {
    let manifests: Vec<&Manifest> = catalog.iter().map(|e| e.manifest).collect();
    let mut plan = Vec::new();
    for (index, manifest) in manifests.iter().enumerate() {
        if manifest.activation != Activation::OnHardware
            || !devices.iter().any(|d| manifest.drives(d))
        {
            continue;
        }
        if let Err(error) = resolve(&manifests, arch, index, &mut plan) {
            let manifest = catalog[index].manifest;
            observe(context, manifest, Event::Failed(&Failure::Resolve(error)));
        }
    }

    let mut loaded: Vec<Loaded<C>> = Vec::new();
    for index in plan {
        let Entry { manifest, load } = catalog[index];
        // El plan va en orden: las dependencias ya se intentaron.
        let broken = loaded.iter().find(|l| {
            !l.active
                && (manifest.depends.iter().any(|d| d.0 == l.manifest.name)
                    || manifest
                        .requires
                        .iter()
                        .any(|c| l.manifest.provides.contains(c)))
        });
        if let Some(broken) = broken {
            let failure = Failure::Dependency(broken.manifest.name);
            observe(context, manifest, Event::Failed(&failure));
            continue;
        }

        observe(context, manifest, Event::Starting);
        let mut instance = load();
        let mine: Vec<pci::Device> = devices
            .iter()
            .filter(|d| manifest.drives(d))
            .copied()
            .collect();
        let active = match instance.start(context, &mine) {
            Ok(()) => {
                observe(context, manifest, Event::Active);
                true
            }
            Err(reason) => {
                observe(context, manifest, Event::Failed(&Failure::Start(reason)));
                false
            }
        };
        loaded.push(Loaded {
            manifest,
            active,
            instance,
        });
    }
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: Version = Version(1, 0, 0);
    const NET: Capability = Capability {
        name: "net",
        version: 1,
    };

    const BASE: Manifest = Manifest {
        name: "base",
        version: V1,
        archs: &[Arch::X86_64],
        kind: Kind::Core,
        activation: Activation::OnDependency,
        provides: &[],
        requires: &[],
        depends: &[],
        conflicts: &[],
        hardware: &[],
        classes: &[],
        ram_kib: 0,
    };

    fn names(catalog: &[&Manifest], root: usize) -> Result<Vec<&'static str>, ResolveError> {
        let mut plan = Vec::new();
        resolve(catalog, Arch::X86_64, root, &mut plan)?;
        Ok(plan.iter().map(|&i| catalog[i].name).collect())
    }

    #[test]
    fn orders_dependencies_and_shares_them() {
        let lib = BASE;
        let a = Manifest {
            name: "a",
            depends: &[("base", V1)],
            ..BASE
        };
        let b = Manifest {
            name: "b",
            depends: &[("a", V1), ("base", V1)],
            ..BASE
        };
        let catalog = [&lib, &a, &b];
        let mut plan = Vec::new();
        resolve(&catalog, Arch::X86_64, 1, &mut plan).unwrap();
        resolve(&catalog, Arch::X86_64, 2, &mut plan).unwrap();
        assert_eq!(plan, [0, 1, 2]);
    }

    #[test]
    fn picks_highest_compatible_version() {
        let old = BASE;
        let new = Manifest {
            version: Version(1, 2, 0),
            ..BASE
        };
        let incompatible = Manifest {
            version: Version(2, 0, 0),
            ..BASE
        };
        let app = Manifest {
            name: "app",
            depends: &[("base", Version(1, 1, 0))],
            ..BASE
        };
        let mut plan = Vec::new();
        resolve(
            &[&old, &new, &incompatible, &app],
            Arch::X86_64,
            3,
            &mut plan,
        )
        .unwrap();
        assert_eq!(plan, [1, 3]);
        assert_eq!(names(&[&old, &app], 1), Err(ResolveError::Missing("base")));
    }

    #[test]
    fn rejects_cycles_conflicts_ambiguity_and_wrong_arch() {
        let a = Manifest {
            name: "a",
            depends: &[("b", V1)],
            ..BASE
        };
        let b = Manifest {
            name: "b",
            depends: &[("a", V1)],
            ..BASE
        };
        assert_eq!(names(&[&a, &b], 0), Err(ResolveError::Cycle("a")));

        let enemy = Manifest {
            name: "enemy",
            conflicts: &["base"],
            ..BASE
        };
        let both = Manifest {
            name: "both",
            depends: &[("base", V1), ("enemy", V1)],
            ..BASE
        };
        assert_eq!(
            names(&[&BASE, &enemy, &both], 2),
            Err(ResolveError::Conflict("enemy", "base"))
        );

        let one = Manifest {
            name: "one",
            provides: &[NET],
            ..BASE
        };
        let two = Manifest {
            name: "two",
            provides: &[NET],
            ..BASE
        };
        let user = Manifest {
            name: "user",
            requires: &[NET],
            ..BASE
        };
        assert_eq!(names(&[&one, &user], 1), Ok(vec!["one", "user"]));
        assert_eq!(
            names(&[&one, &two, &user], 2),
            Err(ResolveError::Ambiguous("net"))
        );
        assert_eq!(names(&[&user], 0), Err(ResolveError::Missing("net")));

        let arm = Manifest {
            archs: &[Arch::Aarch64],
            ..BASE
        };
        assert_eq!(names(&[&arm], 0), Err(ResolveError::Arch("base")));
    }

    #[test]
    fn a_failed_resolution_leaves_the_plan_intact() {
        let broken = Manifest {
            name: "broken",
            depends: &[("base", V1), ("ghost", V1)],
            ..BASE
        };
        let mut plan = Vec::new();
        let result = resolve(&[&BASE, &broken], Arch::X86_64, 1, &mut plan);
        assert_eq!(result, Err(ResolveError::Missing("ghost")));
        assert!(plan.is_empty());
    }

    // Gestor: el contexto anota qué se arrancó.
    struct Probe(bool);
    impl Module<Vec<usize>> for Probe {
        fn start(&mut self, log: &mut Vec<usize>, d: &[pci::Device]) -> Result<(), &'static str> {
            log.push(d.len());
            if self.0 { Ok(()) } else { Err("roto") }
        }
    }

    static LIB: Manifest = BASE;
    static DRIVER: Manifest = Manifest {
        name: "driver",
        activation: Activation::OnHardware,
        depends: &[("base", V1)],
        hardware: &[(1, 2)],
        ..BASE
    };

    const DEVICE: pci::Device = pci::Device {
        bus: 0,
        device: 0,
        function: 0,
        vendor: 1,
        id: 2,
        class: 0,
        subclass: 0,
        interface: 0,
    };

    fn run(lib_works: bool, devices: &[pci::Device]) -> (Vec<usize>, Vec<bool>, usize) {
        let load: fn() -> Box<dyn Module<Vec<usize>>> = if lib_works {
            || Box::new(Probe(true))
        } else {
            || Box::new(Probe(false))
        };
        let catalog = [
            Entry {
                manifest: &LIB,
                load,
            },
            Entry {
                manifest: &DRIVER,
                load: || Box::new(Probe(true)),
            },
        ];
        let (mut log, mut failures) = (Vec::new(), 0);
        let loaded = start(&catalog, Arch::X86_64, devices, &mut log, |_, _, event| {
            failures += usize::from(matches!(event, Event::Failed(_)));
        });
        (log, loaded.iter().map(|l| l.active).collect(), failures)
    }

    #[test]
    fn loads_only_for_present_hardware() {
        assert_eq!(run(true, &[]), (vec![], vec![], 0));
        assert_eq!(
            run(true, &[DEVICE, DEVICE]),
            (vec![0, 2], vec![true, true], 0)
        );
    }

    #[test]
    fn failed_dependency_stops_dependents() {
        assert_eq!(run(false, &[DEVICE]), (vec![0], vec![false], 2));
    }
}
