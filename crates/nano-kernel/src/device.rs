//! Registro de dispositivos: qué hay y qué controlador lo lleva. Cada
//! plataforma anota lo que encuentra; `lshw` lo enseña con un identificador
//! igual para todos los buses.

use crate::pci;
use crate::system::{self, Ring};
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};

static DEVICES: Ring = Ring::new();
static CLAIMS: Ring = Ring::new();
static RESOURCES: Ring = Ring::new();
static DMA: Ring = Ring::new();

/// Puesto en el bus: `bb:dd.f`.
fn place(d: pci::Device) -> String {
    format!("{:02x}:{:02x}.{}", d.bus, d.device, d.function)
}

/// Un dispositivo PCI que ha encontrado la plataforma, con lo que da
/// [`pci::resources`].
pub fn found(d: pci::Device, resources: &str) {
    RESOURCES.store(&format!("{} {resources}\n", place(d)));
    DEVICES.store(&format!(
        "{} pci:{:04x}:{:04x} pci-class:{:02x}.{:02x}.{:02x}\n",
        place(d),
        d.vendor,
        d.id,
        d.class,
        d.subclass,
        d.interface
    ));
}

/// `driver` se queda con `d`.
pub fn claimed(d: pci::Device, driver: &str) {
    CLAIMS.store(&format!("{} {driver}\n", place(d)));
}

/// Lo que un controlador puede tocar mientras arranca un dispositivo: su
/// configuración y sus ventanas de memoria. También cuenta su memoria DMA.
pub struct Grant {
    pub device: pci::Device,
    /// Se miden la primera vez que pide una: medir desactiva un momento el
    /// dispositivo y no se hace con los que no son suyos.
    pub windows: Option<Vec<(u64, u64)>>,
    pub pages: u32,
}

impl Grant {
    pub fn new(device: pci::Device) -> Self {
        Self {
            device,
            windows: None,
            pages: 0,
        }
    }

    pub fn owns(&self, bus: u8, device: u8, function: u8) -> bool {
        (bus, device, function) == (self.device.bus, self.device.device, self.device.function)
    }

    /// Cuánto mapear de `length` bytes en `address`: hasta donde acaba la
    /// ventana. `None` si no empieza en ninguna.
    pub fn allowed(&self, address: u64, length: u64) -> Option<u64> {
        self.windows
            .iter()
            .flatten()
            .find(|&&(base, size)| address >= base && address - base < size)
            .map(|&(base, size)| length.min(size - (address - base)))
    }
}

/// `driver` pidió `pages` marcos para que `d` lea y escriba.
pub fn dma(d: pci::Device, pages: u32) {
    if pages > 0 {
        DMA.store(&format!("{} dma={}KiB\n", place(d), pages * 4));
    }
}

/// Antes de apagar o reiniciar: quita a cada dispositivo con controlador el
/// permiso de usar la memoria, para que no escriba sobre el arranque
/// siguiente. Devuelve a cuántos.
pub fn quiesce<C: pci::ConfigSpace>(
    config: &mut C,
    write: impl FnMut(&mut C, pci::Device, u32),
) -> usize {
    silence(&CLAIMS.text(), config, write)
}

/// Retira lo que llevaba `driver`: sin acceso a memoria y sin controlador.
pub fn release<C: pci::ConfigSpace>(
    driver: &str,
    config: &mut C,
    write: impl FnMut(&mut C, pci::Device, u32),
) -> usize {
    let claims = CLAIMS.text();
    let held: String = claims
        .lines()
        .filter(|l| l.split_once(' ').is_some_and(|(_, d)| d == driver))
        .map(|l| format!("{l}\n"))
        .collect();
    for line in held.lines() {
        if let Some((at, _)) = line.split_once(' ') {
            CLAIMS.store(&format!("{at} -\n"));
        }
    }
    silence(&held, config, write)
}

fn silence<C: pci::ConfigSpace>(
    claims: &str,
    config: &mut C,
    mut write: impl FnMut(&mut C, pci::Device, u32),
) -> usize {
    let mut done = 0;
    for line in claims.lines() {
        let hex = |from: usize, to: usize| u8::from_str_radix(line.get(from..to)?, 16).ok();
        let (Some(bus), Some(device), Some(function)) = (hex(0, 2), hex(3, 5), hex(6, 7)) else {
            continue;
        };
        let at = pci::Device {
            bus,
            device,
            function,
            vendor: 0,
            id: 0,
            class: 0,
            subclass: 0,
            interface: 0,
        };
        let command = config.read(bus, device, function, 4) & 0xFFFF;
        if command & 4 != 0 {
            write(config, at, command & !4);
            done += 1;
        }
    }
    done
}

/// La salida de `lshw`; con `verbose`, también dónde está cada uno.
pub fn list(verbose: bool) -> String {
    let resources = if verbose {
        let dma = DMA.text();
        let dma: BTreeMap<&str, &str> = dma.lines().filter_map(|l| l.split_once(' ')).collect();
        RESOURCES
            .text()
            .lines()
            .map(|line| {
                let memory = line.split(' ').next().and_then(|at| dma.get(at));
                match memory {
                    Some(memory) => format!("{} {memory}\n", line.trim_end()),
                    None => format!("{line}\n"),
                }
            })
            .collect()
    } else {
        String::new()
    };
    render(
        &DEVICES.text(),
        &CLAIMS.text(),
        &resources,
        &system::messages(),
    )
}

/// `devices` y `claims` son lo anotado; de `log` salen los dispositivos de
/// otros buses, que todavía no dicen quién los lleva.
fn render(devices: &str, claims: &str, resources: &str, log: &str) -> String {
    let resources: BTreeMap<&str, &str> = resources
        .lines()
        .filter_map(|l| l.split_once(' '))
        .collect();
    let mut claims: BTreeMap<&str, &str> =
        claims.lines().filter_map(|l| l.split_once(' ')).collect();
    // La marca de retirado.
    claims.retain(|_, driver| *driver != "-");
    let mut out = String::new();
    let mut unsupported = 0;
    for line in devices.lines() {
        let Some((at, rest)) = line.split_once(' ') else {
            continue;
        };
        let driver = match claims.get(at) {
            Some(&driver) => driver,
            // Los puentes los deja puestos el firmware.
            None if rest.contains("pci-class:06.") => "(bridge)",
            None => {
                unsupported += 1;
                "-"
            }
        };
        out += &format!("{at}  {rest}  {driver}\n");
        if let Some(found) = resources.get(at).filter(|r| !r.is_empty()) {
            out += &format!("         {found}\n");
        }
    }
    let mut others: Vec<String> = Vec::new();
    for line in log.lines() {
        let entry = if let Some(rest) = line.strip_prefix("NANO usb.device=") {
            rest.split_whitespace().next().map(|id| format!("usb:{id}"))
        } else {
            ["i2c", "spi"].iter().find_map(|bus| {
                let rest = line.strip_prefix(&format!("NANO acpi.{bus}="))?;
                let id = rest.split(' ').find_map(|word| word.strip_prefix("id="))?;
                Some(format!("acpi:{id}  {bus}"))
            })
        };
        if let Some(entry) = entry
            && !others.contains(&entry)
        {
            others.push(entry);
        }
    }
    for entry in others {
        out += &format!("-  {entry}\n");
    }
    if !devices.is_empty() {
        out += &format!("pci without driver: {unsupported}\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_stays_inside_its_device() {
        let device = pci::Device {
            bus: 0,
            device: 3,
            function: 0,
            vendor: 1,
            id: 2,
            class: 0,
            subclass: 0,
            interface: 0,
        };
        let mut grant = Grant::new(device);
        assert_eq!(grant.allowed(0x1000, 4), None);
        grant.windows = Some(alloc::vec![(0x1000, 0x1000)]);
        assert_eq!(grant.allowed(0x1000, 0x1100), Some(0x1000));
        assert_eq!(grant.allowed(0x1FFC, 4), Some(4));
        assert_eq!(grant.allowed(0x2000, 4), None);
        assert_eq!(grant.allowed(0xFFF, 4), None);
        assert!(grant.owns(0, 3, 0) && !grant.owns(0, 4, 0));
    }

    #[test]
    fn stops_dma_of_what_has_a_driver() {
        struct Command([u32; 32]);
        impl pci::ConfigSpace for Command {
            fn read(&mut self, _: u8, device: u8, _: u8, _: u8) -> u32 {
                self.0[usize::from(device)]
            }
        }
        let mut config = Command([0x0010_0007; 32]);
        let write = |config: &mut Command, d: pci::Device, value| {
            config.0[usize::from(d.device)] = value;
        };
        assert_eq!(silence("00:03.0 nvme\n", &mut config, write), 1);
        assert_eq!((config.0[3], config.0[4]), (3, 0x0010_0007));
        assert_eq!(silence("00:03.0 nvme\n", &mut config, write), 0);
    }

    #[test]
    fn lists_drivers_and_what_has_none() {
        let devices = "00:00.0 pci:8086:29c0 pci-class:06.00.00\n\
                       00:01.0 pci:1af4:1042 pci-class:01.00.00\n\
                       00:02.0 pci:8086:2280 pci-class:03.00.00\n";
        let log = "NANO usb.device=0627:0001 speed=3 port=1\n\
                   NANO acpi.i2c=0x2c id=FTSC1000 hid=true speed=400000 on=I2C1\n\
                   NANO usb.device=0627:0001 speed=3 port=1\n";
        assert_eq!(
            render(
                devices,
                "00:01.0 virtio-blk\n",
                "00:01.0 mem=0x1000 irq=11\n",
                log
            ),
            "00:00.0  pci:8086:29c0 pci-class:06.00.00  (bridge)\n\
             00:01.0  pci:1af4:1042 pci-class:01.00.00  virtio-blk\n         mem=0x1000 irq=11\n\
             00:02.0  pci:8086:2280 pci-class:03.00.00  -\n\
             -  usb:0627:0001\n\
             -  acpi:FTSC1000  i2c\n\
             pci without driver: 1\n"
        );
    }
}
