//! Inventario de hardware: tablas ACPI y dispositivos PCI.

use crate::cpu::{inl, outl};
use crate::serial::Serial;
use alloc::vec::Vec;
use core::fmt::Write;
use nano_kernel::memory::{MemoryRegion, PAGE_SIZE, RegionKind};
use nano_kernel::{acpi, aml, pci};

/// Mecanismo de configuración 1: registros 0xCF8/0xCFC, sin mapear MMIO.
pub struct Ports;

impl Ports {
    fn select(bus: u8, device: u8, function: u8, offset: u8) {
        let address = 0x8000_0000
            | (u32::from(bus) << 16)
            | (u32::from(device) << 11)
            | (u32::from(function) << 8)
            | u32::from(offset & 0xFC);
        outl(0xCF8, address);
    }

    pub fn write(&mut self, bus: u8, device: u8, function: u8, offset: u8, value: u32) {
        Self::select(bus, device, function, offset);
        outl(0xCFC, value);
    }
}

impl pci::ConfigSpace for Ports {
    fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
        Self::select(bus, device, function, offset);
        inl(0xCFC)
    }
}

/// Deja quietos los controladores antes de apagar o reiniciar.
pub fn shutdown() {
    let drivers = nano_driver::stops::run();
    let devices = nano_kernel::device::quiesce(&mut Ports, |ports, d, value| {
        ports.write(d.bus, d.device, d.function, 4, value);
    });
    let _ = writeln!(Serial, "NANO shutdown drivers={drivers} devices={devices}");
}

/// `rmmod`.
pub fn remove(name: &[u8], admin: bool, out: &mut dyn Write) {
    let owner = nano_driver::stops::id(core::str::from_utf8(name).unwrap_or_default());
    // El temporizador no debe seguir alimentando lo que se retira.
    if admin {
        crate::power::forget(owner);
    }
    let write = |ports: &mut Ports, d: pci::Device, value| {
        ports.write(d.bus, d.device, d.function, 4, value);
    };
    if nano_driver::stops::rmmod(name, admin, &mut Ports, write, out) {
        // El registro del sistema es lo que mira `lsmod`.
        let name = core::str::from_utf8(name).unwrap_or_default();
        let _ = writeln!(Serial, "NANO module.{name}=removed");
    }
}

/// Memoria física que el firmware declaró reservada y las tablas mapean.
/// Excluye la memoria que el kernel reutiliza, así que no puede cambiar.
fn firmware_bytes(regions: &[MemoryRegion], address: u64, length: usize) -> Option<&'static [u8]> {
    let end = address.checked_add(length as u64)?;
    let mut covered = address;
    while covered < end {
        covered = regions
            .iter()
            .find(|r| {
                r.kind == RegionKind::Reserved
                    && r.end() <= 1 << 32
                    && (r.start..r.end()).contains(&covered)
            })?
            .end();
    }
    // SAFETY: mapeado en identidad (reservado bajo 4 GiB), fuera de la página
    // nula, y el kernel nunca escribe en memoria reservada.
    (address >= PAGE_SIZE)
        .then(|| unsafe { core::slice::from_raw_parts(address as *const u8, length) })
}

/// Informa del hardware y devuelve los dispositivos PCI.
pub fn report(rsdp: u64, regions: &[MemoryRegion]) -> Vec<pci::Device> {
    report_acpi(rsdp, regions);
    report_pci()
}

fn report_acpi(rsdp: u64, regions: &[MemoryRegion]) {
    if rsdp == 0 {
        let _ = writeln!(Serial, "NANO acpi=absent");
        return;
    }
    let read = |address, length| firmware_bytes(regions, address, length);
    let mut fadt = acpi::Fadt::EMPTY;
    let mut off = None;
    let summary = acpi::walk(rsdp, read, |table| {
        let name = core::str::from_utf8(&table.signature).unwrap_or("????");
        let _ = writeln!(Serial, "NANO acpi.table={name}");
        match &table.signature {
            b"APIC" => {
                let found = acpi::madt(table.data);
                crate::irq::io_apic(&found);
                let _ = writeln!(Serial, "NANO hw.cpus={}", found.cpus);
                let _ = writeln!(Serial, "NANO hw.io_apics={}", found.io_apics);
            }
            b"DMAR" => crate::iommu::found(table.data),
            b"MCFG" => {
                for window in acpi::mcfg(table.data) {
                    let _ = writeln!(
                        Serial,
                        "NANO hw.pcie_ecam={:#x} buses={}-{}",
                        window.base, window.first_bus, window.last_bus
                    );
                }
            }
            b"FACP" => fadt = acpi::fadt(table.data),
            b"SSDT" => {
                off = off.or_else(|| acpi::s5(table.data));
                report_serial_buses(table.data, read);
            }
            _ => {}
        }
    });
    // La DSDT no está en el índice: la señala la FADT.
    let dsdt = acpi::load(fadt.dsdt, read);
    if let Some(table) = dsdt {
        report_serial_buses(table.data, read);
    }
    let off = dsdt.and_then(|t| acpi::s5(t.data)).or(off);
    let _ = writeln!(Serial, "NANO acpi.poweroff={}", off.is_some());
    crate::power::set(fadt, off);
    // Un ACPI defectuoso no impide arrancar: se informa y se sigue.
    let _ = match summary {
        Ok(s) => writeln!(
            Serial,
            "NANO acpi=ok revision={} tables={} rejected={}",
            s.revision, s.tables, s.rejected
        ),
        Err(error) => writeln!(Serial, "NANO acpi.error={error:?}"),
    };
}

/// Lo que cuelga de I2C y SPI aún no tiene controlador: se anota.
fn report_serial_buses(table: &[u8], read: impl Fn(u64, usize) -> Option<&'static [u8]>) {
    aml::scan(table, |found| {
        let _ = match found {
            aml::Found::Storage {
                id,
                name,
                base,
                stored,
            } => {
                let base = stored
                    .and_then(|at| read(at, 4))
                    .and_then(|b| b.first_chunk())
                    .map_or(base, |&b| u32::from_le_bytes(b));
                crate::loader::declare_storage(base);
                writeln!(
                    Serial,
                    "NANO acpi.storage={name} id={} base={base:#x}",
                    id.as_str()
                )
            }
            aml::Found::Controller {
                id,
                name,
                base,
                stored,
            } => {
                let base = stored
                    .and_then(|at| read(at, 4))
                    .and_then(|b| b.first_chunk())
                    .map_or(base, |&b| u32::from_le_bytes(b));
                crate::i2c::controller(base);
                writeln!(
                    Serial,
                    "NANO acpi.controller={name} id={} base={base:#x}",
                    id.as_str()
                )
            }
            aml::Found::Peripheral(p) => {
                let (bus, at, speed) = match p.bus {
                    aml::Bus::I2c { address, speed } => {
                        crate::i2c::declare(address, p.id, p.hid);
                        ("i2c", address, speed)
                    }
                    aml::Bus::Spi { select, speed } => {
                        crate::spi::declare(p.id.as_str());
                        ("spi", select, speed)
                    }
                };
                writeln!(
                    Serial,
                    "NANO acpi.{bus}={at:#04x} id={} hid={} speed={speed} on={}",
                    p.id.as_str(),
                    p.hid,
                    p.controller
                )
            }
        };
    });
}
fn report_pci() -> Vec<pci::Device> {
    let mut devices = Vec::new();
    pci::scan(&mut Ports, |device| devices.push(device));
    devices.sort_unstable_by_key(|d| (d.bus, d.device, d.function));
    for d in &devices {
        nano_kernel::device::found(*d, &pci::resources(&mut Ports, *d));
        let _ = writeln!(
            Serial,
            "NANO pci {:02x}:{:02x}.{} {:04x}:{:04x} class={:02x}.{:02x}.{:02x}",
            d.bus, d.device, d.function, d.vendor, d.id, d.class, d.subclass, d.interface
        );
    }
    let _ = writeln!(Serial, "NANO hw.pci_devices={}", devices.len());
    devices
}
