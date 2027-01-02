//! Núcleo de Nano OS: no conoce UEFI ni toca hardware. La lógica propia de una
//! arquitectura vive aquí solo si es pura, en módulos con su nombre.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod acpi;
pub mod aml;
pub mod app;
pub mod apple_spi;
pub mod audit;
mod bitmap;
pub mod bluetooth;
pub mod boot_state;
pub mod bruteforce;
pub mod catalog;
mod commands;
pub mod device;
pub mod editor;
pub mod entropy;
pub mod exfat;
pub mod ext4;
pub mod fat;
pub mod fat32;
pub mod fdt;
pub mod fdt_reserve;
pub mod files;
pub mod heap;
pub mod hidkbd;
pub mod https;
pub mod i2c;
pub mod initrd;
pub mod input;
pub mod install;
mod man;
pub mod manager;
pub mod matrix;
pub mod memory;
pub mod module;
pub mod net;
pub mod net_client;
pub mod netcfg;
mod netshell;
mod perms;
pub use netshell::run as network_command;
pub mod ntfs;
pub mod package;
pub mod pager;
pub mod paging39;
pub mod paging_x86_64;
pub mod pci;
pub mod pe;
pub mod process;
pub mod quota;
pub mod riscv_iommu;
pub mod rndis;
pub mod rtc;
pub mod script;
pub mod security;
pub mod services;
pub mod shell;
pub mod smmu;
pub mod system;
pub mod tablet;
mod tar;
mod textutils;
pub mod usb;
mod users;
pub use users::is_admin;
pub mod vault;
pub mod virtio;
pub mod vmd;
pub mod vtd;
pub mod web;

use core::fmt::{self, Write};
use memory::{FrameAllocator, MemoryRegion, MemoryStats};
pub use nano_pkg::{apkg, elf};

/// Versión del contrato entre el arranque y el kernel. No es una ABI pública:
/// ambos lados se compilan juntos; la versión detecta incoherencias.
pub const BOOT_INFO_VERSION: u32 = 2;

pub struct BootInfo<'a> {
    pub version: u32,
    pub regions: &'a [MemoryRegion],
    /// Tamaño en memoria de la imagen del kernel (código, datos y pilas).
    pub image_bytes: u64,
    pub stack_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum KernelError {
    BootVersion {
        found: u32,
    },
    NoUsableMemory,
    /// El mapa de bits prestado es menor que el que exige el mapa de memoria.
    BitmapTooSmall,
    Console,
}

impl From<fmt::Error> for KernelError {
    fn from(_: fmt::Error) -> Self {
        KernelError::Console
    }
}

/// Inicialización común. Devuelve el asignador de marcos sobre `bitmap`.
pub fn init<'a>(
    info: &BootInfo<'a>,
    bitmap: &'a mut [u64],
    out: &mut impl Write,
) -> Result<FrameAllocator<'a>, KernelError> {
    if info.version != BOOT_INFO_VERSION {
        return Err(KernelError::BootVersion {
            found: info.version,
        });
    }
    let stats = MemoryStats::from_regions(info.regions);
    if stats.usable_bytes == 0 {
        return Err(KernelError::NoUsableMemory);
    }
    if bitmap.len() < FrameAllocator::bitmap_words(info.regions) {
        return Err(KernelError::BitmapTooSmall);
    }
    writeln!(out, "NANO mem.total_kib={}", stats.total_bytes / 1024)?;
    writeln!(out, "NANO mem.usable_kib={}", stats.usable_bytes / 1024)?;
    writeln!(
        out,
        "NANO mem.boot_reclaimable_kib={}",
        stats.reclaimable_bytes / 1024
    )?;
    writeln!(out, "NANO mem.kernel_image_kib={}", info.image_bytes / 1024)?;
    writeln!(out, "NANO mem.kernel_stack_kib={}", info.stack_bytes / 1024)?;
    Ok(FrameAllocator::new(info.regions, bitmap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory::RegionKind;

    const RAM: [MemoryRegion; 1] = [MemoryRegion::new(0x10_0000, 256, RegionKind::Usable)];

    fn info(version: u32, regions: &[MemoryRegion]) -> BootInfo<'_> {
        BootInfo {
            version,
            regions,
            image_bytes: 4096,
            stack_bytes: 4096,
        }
    }

    fn error(info: &BootInfo, words: usize) -> Option<KernelError> {
        init(info, &mut vec![0; words], &mut String::new()).err()
    }

    #[test]
    fn rejects_wrong_version() {
        assert_eq!(
            error(&info(99, &[]), 0),
            Some(KernelError::BootVersion { found: 99 })
        );
    }

    #[test]
    fn rejects_machine_without_usable_memory() {
        let regions = [MemoryRegion::new(0, 16, RegionKind::Reserved)];
        assert_eq!(
            error(&info(BOOT_INFO_VERSION, &regions), 0),
            Some(KernelError::NoUsableMemory)
        );
    }

    #[test]
    fn rejects_short_bitmap() {
        assert_eq!(
            error(&info(BOOT_INFO_VERSION, &RAM), 1),
            Some(KernelError::BitmapTooSmall)
        );
    }

    #[test]
    fn reports_memory() {
        let mut words = vec![0; FrameAllocator::bitmap_words(&RAM)];
        let mut out = String::new();
        assert!(init(&info(BOOT_INFO_VERSION, &RAM), &mut words, &mut out).is_ok());
        assert!(out.contains("NANO mem.usable_kib=1024"));
    }
}
