//! Tablas de páginas propias: identidad, página nula y guardas sin mapear, y
//! permisos de la imagen según sus secciones PE (nunca escritura y ejecución).

use alloc::vec::Vec;
use core::arch::asm;
use nano_kernel::memory::{FrameAllocator, MemoryRegion, PAGE_SIZE, RegionKind};
use nano_kernel::paging_x86_64::{MapError, Mapper, NO_EXECUTE, Tables, WRITE};
use nano_kernel::pe;

const FOUR_GIB: u64 = 1 << 32;

pub struct Physical<'a, 'r> {
    frames: &'a mut FrameAllocator<'r>,
    used: u64,
    /// Si está presente, anota cada tabla nueva para poder liberarla.
    owned: Option<&'a mut Vec<u64>>,
}

impl<'a, 'r> Physical<'a, 'r> {
    fn new(frames: &'a mut FrameAllocator<'r>) -> Self {
        Self {
            frames,
            used: 0,
            owned: None,
        }
    }

    pub fn owning(frames: &'a mut FrameAllocator<'r>, owned: &'a mut Vec<u64>) -> Self {
        Self {
            frames,
            used: 0,
            owned: Some(owned),
        }
    }
}

/// Acceso de solo consulta a unas tablas.
pub struct Walk;

impl Tables for Walk {
    fn alloc(&mut self) -> Option<u64> {
        None
    }

    fn entry(&mut self, table: u64, index: usize) -> &mut u64 {
        // SAFETY: las tablas están en RAM mapeada en identidad.
        unsafe { &mut *(table as *mut u64).add(index) }
    }
}

impl Tables for Physical<'_, '_> {
    fn alloc(&mut self) -> Option<u64> {
        let frame = self.frames.alloc()?;
        // SAFETY: marco libre recién reservado y mapeado en identidad.
        unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
        self.used += 1;
        if let Some(owned) = &mut self.owned {
            owned.push(frame);
        }
        Some(frame)
    }

    fn entry(&mut self, table: u64, index: usize) -> &mut u64 {
        // SAFETY: `table` viene de `alloc` e `index` es menor que 512.
        unsafe { &mut *(table as *mut u64).add(index) }
    }
}

#[derive(Debug)]
pub enum Error {
    /// El detalle solo se lee al imprimirlo con `Debug`.
    Map(#[allow(dead_code)] MapError),
    Image,
    FiveLevelPaging,
}

impl From<MapError> for Error {
    fn from(error: MapError) -> Self {
        Error::Map(error)
    }
}

/// Imagen cargada por el firmware.
#[derive(Clone, Copy)]
pub struct Image {
    pub base: u64,
    pub size: u64,
}

/// Las tablas activas.
pub struct Paging {
    mapper: Mapper,
    /// Memoria que ocupaban al activarse.
    pub bytes: u64,
}

impl Paging {
    pub fn root(&self) -> u64 {
        self.mapper.root()
    }

    /// Tablas de un espacio de direcciones que comparte las del kernel.
    pub fn fork(&self, tables: &mut Physical) -> Result<Mapper, MapError> {
        self.mapper.fork(tables)
    }

    /// Mapea una página de la zona de controladores.
    pub fn map_page(
        &mut self,
        frames: &mut FrameAllocator,
        address: u64,
        physical: u64,
        flags: u64,
    ) -> Result<(), Error> {
        let mut tables = Physical::new(frames);
        Ok(self
            .mapper
            .map_page(&mut tables, address, physical, flags)?)
    }

    /// Mapea registros de un dispositivo, sin caché ni ejecución. Rechaza los
    /// rangos que pisen RAM.
    pub fn map_mmio(
        &mut self,
        frames: &mut FrameAllocator,
        regions: &[MemoryRegion],
        address: u64,
        length: u64,
    ) -> Result<(), Error> {
        const UNCACHED: u64 = (1 << 3) | (1 << 4); // PWT y PCD
        let start = address / PAGE_SIZE * PAGE_SIZE;
        let end = address
            .checked_add(length)
            .and_then(|end| end.checked_next_multiple_of(PAGE_SIZE))
            .ok_or(Error::Map(MapError::BadRange))?;
        let ram = regions
            .iter()
            .any(|r| r.kind != RegionKind::Reserved && r.start < end && start < r.end());
        if ram || start < PAGE_SIZE {
            return Err(Error::Map(MapError::BadRange));
        }
        let mut tables = Physical::new(frames);
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            // Una página ya mapeada (otra ventana del mismo BAR) vale tal cual.
            if self.mapper.lookup(&mut tables, page).is_none() {
                let flags = WRITE | NO_EXECUTE | UNCACHED;
                self.mapper
                    .map(&mut tables, page, page + PAGE_SIZE, flags)?;
            }
        }
        Ok(())
    }
}

/// Construye las tablas y las activa.
///
/// # Safety
/// Las regiones deben ser el mapa del firmware, `image` esta imagen y `guards`
/// direcciones de página ordenadas que nada esté usando.
pub unsafe fn activate(
    frames: &mut FrameAllocator,
    regions: &[MemoryRegion],
    image: Image,
    guards: &[u64],
    // Código del firmware que se llama en ejecución; ceros si no hay.
    runtime: &[(u64, u64)],
) -> Result<Paging, Error> {
    let mut cr4: u64;
    // SAFETY: lectura de un registro de control en anillo 0.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack)) };
    if cr4 & (1 << 12) != 0 {
        return Err(Error::FiveLevelPaging);
    }

    let mut tables = Physical::new(frames);
    let mut mapper = Mapper::new(&mut tables)?;
    let image_end = image.base + image.size.next_multiple_of(PAGE_SIZE);
    if image.base < PAGE_SIZE {
        return Err(Error::Image);
    }
    let mut holes = [(0, 0); 2 + crate::nvram::RANGES];
    holes[..2].copy_from_slice(&[(0, PAGE_SIZE), (image.base, image_end)]);
    let mut count = 2;
    for &range in runtime.iter().filter(|r| r.0 >= PAGE_SIZE && r.1 > r.0) {
        holes[count] = range;
        count += 1;
    }
    let holes = &mut holes[..count];
    holes.sort_unstable();
    let holes = &*holes;

    // RAM y, por debajo de 4 GiB, también lo reservado (ACPI, firmware, MMIO).
    // Datos: escritura sin ejecución.
    for region in regions {
        if region.kind == RegionKind::Reserved && region.end() > FOUR_GIB {
            continue;
        }
        mapper.map_except(
            &mut tables,
            region.start,
            region.end(),
            holes,
            WRITE | NO_EXECUTE,
        )?;
    }
    // Con escritura y ejecución: sus datos van en los mismos trozos.
    for &(start, end) in runtime.iter().filter(|r| r.0 >= PAGE_SIZE && r.1 > r.0) {
        mapper.map_except(&mut tables, start, end, &[], WRITE)?;
    }

    let mut guard_holes = [(0, 0); 4];
    for (hole, &guard) in guard_holes.iter_mut().zip(guards) {
        *hole = (guard, guard + PAGE_SIZE);
    }
    let guard_holes = &guard_holes[..guards.len().min(4)];

    // SAFETY: la imagen está cargada en `base` y ocupa `size` bytes.
    let bytes =
        unsafe { core::slice::from_raw_parts(image.base as *const u8, image.size as usize) };
    // Cabeceras: solo lectura.
    mapper.map(&mut tables, image.base, image.base + PAGE_SIZE, NO_EXECUTE)?;
    for section in pe::parse(bytes).ok_or(Error::Image)?.sections() {
        let start = image.base + section.address;
        let end = start + section.size.next_multiple_of(PAGE_SIZE);
        let flags = match (section.write, section.execute) {
            (true, true) => return Err(Error::Image),
            (true, false) => WRITE | NO_EXECUTE,
            (false, true) => 0,
            (false, false) => NO_EXECUTE,
        };
        mapper.map_except(&mut tables, start, end, guard_holes, flags)?;
    }

    let (root, used) = (mapper.root(), tables.used);
    // SAFETY: las tablas cubren el código, la pila y los datos en uso, con las
    // mismas direcciones. NXE y WP hacen efectivos los permisos.
    unsafe {
        asm!(
            "mov ecx, 0xC0000080", // EFER
            "rdmsr",
            "or eax, 0x800",       // NXE
            "and eax, 0xFFFFFFFE", // sin `syscall`: solo se entra por la IDT
            "wrmsr",
            "mov rax, cr0",
            "or rax, 0x10000",     // WP
            "mov cr0, rax",
            out("eax") _, out("ecx") _, out("edx") _,
        );
        asm!("mov cr3, {}", in(reg) root, options(nostack));
        // Vaciar también las entradas globales que dejara el firmware.
        cr4 &= !(1 << 7);
        asm!("mov cr4, {}", in(reg) cr4, options(nostack));
    }
    Ok(Paging {
        mapper,
        bytes: used * PAGE_SIZE,
    })
}
