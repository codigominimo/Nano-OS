//! Inventario de hardware: tablas ACPI y dispositivos PCI.

use crate::cpu::{inl, outl};
use crate::serial::Serial;
use alloc::vec::Vec;
use core::fmt::Write;
use nano_kernel::memory::{MemoryRegion, PAGE_SIZE, RegionKind};
use nano_kernel::{acpi, pci};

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
                let _ = writeln!(Serial, "NANO hw.cpus={}", found.cpus);
                let _ = writeln!(Serial, "NANO hw.io_apics={}", found.io_apics);
            }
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
            b"SSDT" => off = off.or_else(|| acpi::s5(table.data)),
            _ => {}
        }
    });
    // La DSDT no está en el índice: la señala la FADT.
    let dsdt = acpi::load(fadt.dsdt, read);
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

fn report_pci() -> Vec<pci::Device> {
    let mut devices = Vec::new();
    pci::scan(&mut Ports, |device| devices.push(device));
    devices.sort_unstable_by_key(|d| (d.bus, d.device, d.function));
    for d in &devices {
        let _ = writeln!(
            Serial,
            "NANO pci {:02x}:{:02x}.{} {:04x}:{:04x} class={:02x}.{:02x}.{:02x}",
            d.bus, d.device, d.function, d.vendor, d.id, d.class, d.subclass, d.interface
        );
    }
    let _ = writeln!(Serial, "NANO hw.pci_devices={}", devices.len());
    devices
}
