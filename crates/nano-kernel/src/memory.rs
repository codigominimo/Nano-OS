//! Mapa de memoria física y asignador de marcos con liberación.

use crate::bitmap::Bitmap;

pub const PAGE_SIZE: u64 = 4096;
/// El primer MiB se deja intacto (legado del PC y detección de punteros nulos).
const LOW_LIMIT: u64 = 0x10_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// Libre desde ya.
    Usable,
    /// Del firmware; reutilizable cuando el kernel tenga pila y tablas propias.
    BootReclaimable,
    /// Imagen del kernel.
    Kernel,
    /// Firmware, ACPI, MMIO: no tocar.
    Reserved,
}

#[derive(Clone, Copy, Debug)]
pub struct MemoryRegion {
    pub start: u64,
    pub pages: u64,
    pub kind: RegionKind,
}

impl MemoryRegion {
    pub const fn new(start: u64, pages: u64, kind: RegionKind) -> Self {
        Self { start, pages, kind }
    }

    pub fn end(&self) -> u64 {
        self.start
            .saturating_add(self.pages.saturating_mul(PAGE_SIZE))
    }

    /// Parte de la región que el asignador puede gestionar, en marcos.
    fn frames(&self) -> core::ops::Range<u64> {
        self.start.max(LOW_LIMIT) / PAGE_SIZE..self.end() / PAGE_SIZE
    }

    fn manageable(&self) -> bool {
        matches!(self.kind, RegionKind::Usable | RegionKind::BootReclaimable)
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct MemoryStats {
    /// RAM descrita por el firmware (sin regiones reservadas, que incluyen MMIO).
    pub total_bytes: u64,
    pub usable_bytes: u64,
    pub reclaimable_bytes: u64,
}

impl MemoryStats {
    pub fn from_regions(regions: &[MemoryRegion]) -> Self {
        let mut stats = Self::default();
        for region in regions {
            let bytes = region.pages.saturating_mul(PAGE_SIZE);
            match region.kind {
                RegionKind::Usable => stats.usable_bytes += bytes,
                RegionKind::BootReclaimable => stats.reclaimable_bytes += bytes,
                RegionKind::Kernel => {}
                RegionKind::Reserved => continue,
            }
            stats.total_bytes += bytes;
        }
        stats
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FreeError {
    Unaligned,
    /// La dirección no pertenece a memoria gestionada.
    NotManaged,
    /// Doble liberación.
    NotAllocated,
}

/// Asignador de marcos de 4 KiB: un bit por marco hasta la dirección más alta
/// gestionable.
pub struct FrameAllocator<'a> {
    regions: &'a [MemoryRegion],
    used: Bitmap<'a>,
    free: u64,
    reclaimed: bool,
}

impl<'a> FrameAllocator<'a> {
    /// Palabras de 64 bits que necesita el mapa de bits para estas regiones.
    pub fn bitmap_words(regions: &[MemoryRegion]) -> usize {
        let top = regions
            .iter()
            .filter(|r| r.manageable())
            .map(|r| r.frames().end)
            .max()
            .unwrap_or(0);
        top.div_ceil(64) as usize
    }

    /// Lugar en memoria `Usable` donde alojar el propio mapa de bits. Después hay
    /// que apartarlo con [`FrameAllocator::reserve`].
    pub fn bitmap_home(regions: &[MemoryRegion]) -> Option<u64> {
        let bytes = Self::bitmap_words(regions) as u64 * 8;
        regions
            .iter()
            .filter(|r| r.kind == RegionKind::Usable)
            .find(|r| {
                let frames = r.frames();
                frames.end.saturating_sub(frames.start) * PAGE_SIZE >= bytes
            })
            .map(|r| r.frames().start * PAGE_SIZE)
    }

    /// `words` debe tener al menos [`FrameAllocator::bitmap_words`] elementos.
    pub fn new(regions: &'a [MemoryRegion], words: &'a mut [u64]) -> Self {
        let mut allocator = Self {
            regions,
            used: Bitmap::filled(words),
            free: 0,
            reclaimed: false,
        };
        allocator.release(RegionKind::Usable);
        allocator
    }

    fn release(&mut self, kind: RegionKind) -> u64 {
        let mut released = 0;
        for region in self.regions.iter().filter(|r| r.kind == kind) {
            for frame in region.frames() {
                let index = frame as usize;
                if index < self.used.len() && self.used.get(index) {
                    self.used.set(index, false);
                    released += 1;
                }
            }
        }
        self.free += released;
        released
    }

    /// Incorpora la memoria de arranque del firmware y devuelve cuántos bytes
    /// ganó. Solo es seguro cuando ya no se usan su pila ni sus tablas.
    pub fn reclaim_boot_memory(&mut self) -> u64 {
        if self.reclaimed {
            return 0;
        }
        self.reclaimed = true;
        self.release(RegionKind::BootReclaimable) * PAGE_SIZE
    }

    pub fn free_bytes(&self) -> u64 {
        self.free * PAGE_SIZE
    }

    /// Dirección física de un marco, o `None` si no quedan.
    pub fn alloc(&mut self) -> Option<u64> {
        self.alloc_contiguous(1)
    }

    pub fn alloc_contiguous(&mut self, count: usize) -> Option<u64> {
        let first = self.used.find_free(count, 1)?;
        for index in first..first + count {
            self.used.set(index, true);
        }
        self.free -= count as u64;
        Some(first as u64 * PAGE_SIZE)
    }

    /// Aparta marcos concretos que deben estar libres. Todo o nada.
    pub fn reserve(&mut self, address: u64, count: usize) -> bool {
        let first = (address / PAGE_SIZE) as usize;
        let free = address.is_multiple_of(PAGE_SIZE)
            && first
                .checked_add(count)
                .is_some_and(|end| end <= self.used.len())
            && (first..first + count).all(|i| !self.used.get(i));
        if free {
            for index in first..first + count {
                self.used.set(index, true);
            }
            self.free -= count as u64;
        }
        free
    }

    pub fn free(&mut self, address: u64) -> Result<(), FreeError> {
        if !address.is_multiple_of(PAGE_SIZE) {
            return Err(FreeError::Unaligned);
        }
        let frame = address / PAGE_SIZE;
        let managed = self.regions.iter().any(|r| {
            (r.kind == RegionKind::Usable
                || (self.reclaimed && r.kind == RegionKind::BootReclaimable))
                && r.frames().contains(&frame)
        });
        if !managed {
            return Err(FreeError::NotManaged);
        }
        if !self.used.get(frame as usize) {
            return Err(FreeError::NotAllocated);
        }
        self.used.set(frame as usize, false);
        self.free += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGIONS: [MemoryRegion; 4] = [
        MemoryRegion::new(0, 16, RegionKind::Usable),
        MemoryRegion::new(0x10_0000, 4, RegionKind::Kernel),
        MemoryRegion::new(0x30_0000, 2, RegionKind::BootReclaimable),
        MemoryRegion::new(0x20_0000, 3, RegionKind::Usable),
    ];

    fn words() -> Vec<u64> {
        vec![0; FrameAllocator::bitmap_words(&REGIONS)]
    }

    #[test]
    fn hands_out_only_usable_memory_above_one_mib() {
        let mut words = words();
        let mut frames = FrameAllocator::new(&REGIONS, &mut words);
        assert_eq!(frames.free_bytes(), 3 * PAGE_SIZE);
        assert_eq!(frames.alloc(), Some(0x20_0000));
        assert_eq!(frames.alloc(), Some(0x20_1000));
        assert_eq!(frames.alloc(), Some(0x20_2000));
        assert_eq!(frames.alloc(), None);
    }

    #[test]
    fn freed_frames_are_reused() {
        let mut words = words();
        let mut frames = FrameAllocator::new(&REGIONS, &mut words);
        let first = frames.alloc().unwrap();
        frames.alloc().unwrap();
        assert_eq!(frames.free(first), Ok(()));
        assert_eq!(frames.alloc(), Some(first));
    }

    #[test]
    fn rejects_bad_frees() {
        let mut words = words();
        let mut frames = FrameAllocator::new(&REGIONS, &mut words);
        let frame = frames.alloc().unwrap();
        assert_eq!(frames.free(frame + 1), Err(FreeError::Unaligned));
        assert_eq!(frames.free(0x10_0000), Err(FreeError::NotManaged));
        assert_eq!(frames.free(0x30_0000), Err(FreeError::NotManaged));
        assert_eq!(frames.free(0x9000_0000), Err(FreeError::NotManaged));
        assert_eq!(frames.free(frame), Ok(()));
        assert_eq!(frames.free(frame), Err(FreeError::NotAllocated));
    }

    #[test]
    fn contiguous_and_reserved_frames() {
        let mut words = words();
        let mut frames = FrameAllocator::new(&REGIONS, &mut words);
        assert!(frames.reserve(0x20_1000, 1));
        assert!(!frames.reserve(0x20_0000, 2));
        assert_eq!(frames.alloc_contiguous(2), None);
        frames.free(0x20_1000).unwrap();
        assert_eq!(frames.alloc_contiguous(3), Some(0x20_0000));
        assert_eq!(frames.alloc_contiguous(0), None);
    }

    #[test]
    fn reclaims_boot_memory_once() {
        let mut words = words();
        let mut frames = FrameAllocator::new(&REGIONS, &mut words);
        assert_eq!(frames.reclaim_boot_memory(), 2 * PAGE_SIZE);
        assert_eq!(frames.reclaim_boot_memory(), 0);
        assert_eq!(frames.free_bytes(), 5 * PAGE_SIZE);
    }

    #[test]
    fn bitmap_lives_in_usable_memory() {
        assert_eq!(FrameAllocator::bitmap_words(&REGIONS), 13);
        assert_eq!(FrameAllocator::bitmap_home(&REGIONS), Some(0x20_0000));
    }

    #[test]
    fn stats_ignore_reserved() {
        let regions = [
            MemoryRegion::new(0x10_0000, 2, RegionKind::Usable),
            MemoryRegion::new(0x20_0000, 3, RegionKind::BootReclaimable),
            MemoryRegion::new(0xF000_0000, 1000, RegionKind::Reserved),
        ];
        let stats = MemoryStats::from_regions(&regions);
        assert_eq!(stats.total_bytes, 5 * PAGE_SIZE);
        assert_eq!(stats.usable_bytes, 2 * PAGE_SIZE);
        assert_eq!(stats.reclaimable_bytes, 3 * PAGE_SIZE);
    }
}
