//! Registro de dispositivos: qué hay y qué controlador lo lleva. Cada
//! plataforma anota lo que encuentra; `lshw` lo enseña con un identificador
//! igual para todos los buses.

use crate::pci;
use crate::system::{self, Ring};
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};

static DEVICES: Ring = Ring::new();
static CLAIMS: Ring = Ring::new();
static RESOURCES: Ring = Ring::new();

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

/// La salida de `lshw`; con `verbose`, también dónde está cada uno.
pub fn list(verbose: bool) -> String {
    let resources = if verbose {
        RESOURCES.text()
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
    let claims: BTreeMap<&str, &str> = claims.lines().filter_map(|l| l.split_once(' ')).collect();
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
