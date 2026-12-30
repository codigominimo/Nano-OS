//! Subconjunto mínimo de UEFI 2.x. Solo se declara lo que se usa; el resto son
//! huecos del tamaño correcto para conservar los desplazamientos.

use core::ffi::c_void;
use nano_kernel::memory::{MemoryRegion, RegionKind};

pub type Handle = *mut c_void;
type Status = usize;

#[repr(C)]
struct TableHeader {
    signature: u64,
    revision: u32,
    size: u32,
    crc: u32,
    reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console: [*const c_void; 6],
    runtime_services: *const c_void,
    pub boot_services: *const BootServices,
    table_count: usize,
    tables: *const ConfigurationTable,
}

#[repr(C)]
struct ConfigurationTable {
    guid: Guid,
    pointer: *const c_void,
}

const ACPI_2: Guid = Guid(
    0x8868_E871,
    0xE4F1,
    0x11D3,
    [0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81],
);
const ACPI_1: Guid = Guid(
    0xEB9D_2D30,
    0x2D88,
    0x11D3,
    [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D],
);

/// Dirección del RSDP de ACPI, preferiblemente 2.0 o posterior.
///
/// # Safety
/// `system_table` debe ser la del firmware.
pub unsafe fn rsdp(system_table: *const SystemTable) -> Option<u64> {
    // SAFETY: el firmware describe `table_count` entradas en `tables`.
    let tables =
        unsafe { core::slice::from_raw_parts((*system_table).tables, (*system_table).table_count) };
    [ACPI_2, ACPI_1]
        .iter()
        .find_map(|guid| tables.iter().find(|t| t.guid == *guid))
        .map(|t| t.pointer as u64)
}

#[repr(C)]
pub struct BootServices {
    header: TableHeader,
    _tpl_and_pages: [usize; 4],
    get_memory_map:
        unsafe extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status,
    allocate_pool: unsafe extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status,
    _pool_events_protocols: [usize; 10],
    handle_protocol: unsafe extern "efiapi" fn(Handle, *const Guid, *mut *const c_void) -> Status,
    _protocols_images: [usize; 9],
    exit_boot_services: unsafe extern "efiapi" fn(Handle, usize) -> Status,
    _monotonic_count: usize,
    pub stall: unsafe extern "efiapi" fn(usize) -> Status,
    _watchdog_to_handles: [usize; 8],
    locate_protocol:
        unsafe extern "efiapi" fn(*const Guid, *const c_void, *mut *const c_void) -> Status,
}

// Si un hueco está mal contado, no compila.
const _: () = {
    assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
    assert!(core::mem::offset_of!(BootServices, allocate_pool) == 64);
    assert!(core::mem::offset_of!(BootServices, handle_protocol) == 152);
    assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
    assert!(core::mem::offset_of!(BootServices, stall) == 248);
    assert!(core::mem::offset_of!(BootServices, locate_protocol) == 320);
    assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
    assert!(core::mem::offset_of!(SystemTable, table_count) == 104);
    assert!(core::mem::offset_of!(SystemTable, tables) == 112);
};

#[repr(C)]
#[derive(PartialEq)]
struct Guid(u32, u16, u16, [u8; 8]);

const LOADED_IMAGE: Guid = Guid(
    0x5B1B_31A1,
    0x9562,
    0x11D2,
    [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent: Handle,
    system_table: *const c_void,
    device: Handle,
    file_path: *const c_void,
    reserved: *const c_void,
    options_size: u32,
    options: *const c_void,
    image_base: *const c_void,
    image_size: u64,
}

const FILE_SYSTEM: Guid = Guid(
    0x964E_5B22,
    0x6459,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);
/// Un archivo mayor se ignora.
const MAX_FILE: u64 = 4 * 1024 * 1024;

#[repr(C)]
struct FileSystem {
    revision: u64,
    open_volume: unsafe extern "efiapi" fn(*mut FileSystem, *mut *mut File) -> Status,
}

#[repr(C)]
struct File {
    revision: u64,
    open: unsafe extern "efiapi" fn(*mut File, *mut *mut File, *const u16, u64, u64) -> Status,
    close: unsafe extern "efiapi" fn(*mut File) -> Status,
    delete: usize,
    read: unsafe extern "efiapi" fn(*mut File, *mut usize, *mut u8) -> Status,
    write: usize,
    get_position: unsafe extern "efiapi" fn(*mut File, *mut u64) -> Status,
    set_position: unsafe extern "efiapi" fn(*mut File, u64) -> Status,
}

/// ¿Nos arrancó el cargador para probar este sistema?
///
/// # Safety
/// `services` e `image` deben ser válidos y los servicios seguir activos.
pub unsafe fn is_trial(services: *const BootServices, image: Handle) -> bool {
    // SAFETY: protocolo del firmware; las opciones miden `options_size`.
    unsafe {
        let mut interface: *const c_void = core::ptr::null();
        if ((*services).handle_protocol)(image, &LOADED_IMAGE, &mut interface) != 0 {
            return false;
        }
        let loaded = &*interface.cast::<LoadedImage>();
        loaded.options_size == 4
            && !loaded.options.is_null()
            && loaded.options.cast::<[u8; 4]>().read_unaligned() == *b"CAND"
    }
}

/// Lee un archivo del volumen de arranque a memoria `LoaderData`, que el kernel
/// conserva. `None` si no existe o está vacío.
///
/// # Safety
/// `services` e `image` deben ser válidos y los servicios seguir activos.
pub unsafe fn read_file(
    services: *const BootServices,
    image: Handle,
    name: &str,
) -> Option<&'static [u8]> {
    // La cadena UTF-16 termina en cero.
    let mut path = [0_u16; 64];
    if name.len() >= path.len() {
        return None;
    }
    for (out, byte) in path.iter_mut().zip(name.bytes()) {
        *out = u16::from(byte);
    }

    // SAFETY: protocolos y funciones entregados por el firmware.
    unsafe {
        let mut interface: *const c_void = core::ptr::null();
        if ((*services).handle_protocol)(image, &LOADED_IMAGE, &mut interface) != 0 {
            return None;
        }
        let device = (*interface.cast::<LoadedImage>()).device;
        if ((*services).handle_protocol)(device, &FILE_SYSTEM, &mut interface) != 0 {
            return None;
        }
        let system = interface.cast::<FileSystem>().cast_mut();
        let mut root = core::ptr::null_mut();
        if ((*system).open_volume)(system, &mut root) != 0 {
            return None;
        }
        let mut file = core::ptr::null_mut();
        if ((*root).open)(root, &mut file, path.as_ptr(), 1, 0) != 0 {
            return None;
        }
        // Ir al final para conocer el tamaño.
        let mut size = 0;
        if ((*file).set_position)(file, u64::MAX) != 0
            || ((*file).get_position)(file, &mut size) != 0
            || ((*file).set_position)(file, 0) != 0
            || size == 0
            || size > MAX_FILE
        {
            return None;
        }
        let mut buffer = core::ptr::null_mut();
        const LOADER_DATA: u32 = 2;
        if ((*services).allocate_pool)(LOADER_DATA, size as usize, &mut buffer) != 0 {
            return None;
        }
        let mut length = size as usize;
        if ((*file).read)(file, &mut length, buffer) != 0 || length != size as usize {
            return None;
        }
        ((*file).close)(file);
        ((*root).close)(root);
        Some(core::slice::from_raw_parts(buffer, length))
    }
}

const GRAPHICS_OUTPUT: Guid = Guid(
    0x9042_A9DE,
    0x23DC,
    0x4A38,
    [0x96, 0xFB, 0x7A, 0xDE, 0xD0, 0x80, 0x51, 0x6A],
);

#[repr(C)]
struct GraphicsOutput {
    query_mode: unsafe extern "efiapi" fn(
        *const GraphicsOutput,
        u32,
        *mut usize,
        *mut *const GraphicsInfo,
    ) -> usize,
    set_mode: unsafe extern "efiapi" fn(*const GraphicsOutput, u32) -> usize,
    _blt: usize,
    mode: *const GraphicsMode,
}

#[repr(C)]
struct GraphicsMode {
    max_mode: u32,
    mode: u32,
    info: *const GraphicsInfo,
    info_size: usize,
    base: u64,
    size: usize,
}

#[repr(C)]
struct GraphicsInfo {
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    masks: [u32; 4],
    stride: u32,
}

const ACTIVE_EDID: Guid = Guid(
    0xBD8C_1056,
    0x9F36,
    0x44EC,
    [0x92, 0xA8, 0xA6, 0x33, 0x7F, 0x81, 0x79, 0x86],
);

#[repr(C)]
struct Edid {
    size: u32,
    data: *const u8,
}

/// Resolución propia del panel: el primer modo detallado de su EDID.
///
/// # Safety
/// Como en [`display`].
unsafe fn native(services: *const BootServices) -> Option<(u32, u32)> {
    let mut interface: *const c_void = core::ptr::null();
    // SAFETY: protocolo entregado por el firmware; `size` acota los datos.
    unsafe {
        let status = ((*services).locate_protocol)(&ACTIVE_EDID, core::ptr::null(), &mut interface);
        if status != 0 || interface.is_null() {
            return None;
        }
        let edid = &*interface.cast::<Edid>();
        if edid.data.is_null() || edid.size < 128 {
            return None;
        }
        let data = core::slice::from_raw_parts(edid.data, 128);
        let width = u32::from(data[56]) | u32::from(data[58] & 0xF0) << 4;
        let height = u32::from(data[59]) | u32::from(data[61] & 0xF0) << 4;
        (width != 0 && height != 0).then_some((width, height))
    }
}

/// Pone el modo de la resolución del panel, si el firmware lo ofrece. Sin
/// EDID no se toca lo que dejó puesto.
///
/// # Safety
/// Como en [`display`].
unsafe fn use_native(services: *const BootServices, output: *const GraphicsOutput) {
    // SAFETY: estructuras y funciones entregadas por el firmware.
    unsafe {
        let Some(wanted) = native(services) else {
            return;
        };
        let mode = &*(*output).mode;
        if ((*mode.info).width, (*mode.info).height) == wanted {
            return;
        }
        for number in 0..mode.max_mode {
            let (mut size, mut info) = (0, core::ptr::null());
            if ((*output).query_mode)(output, number, &mut size, &mut info) == 0
                && !info.is_null()
                && ((*info).width, (*info).height) == wanted
                && (*info).format <= 1
            {
                ((*output).set_mode)(output, number);
                return;
            }
        }
    }
}

/// Pantalla lineal de 32 bits, a la resolución del panel si se conoce.
#[derive(Clone, Copy)]
pub struct Display {
    pub base: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bgr: bool,
}

/// # Safety
/// `services` debe ser válido y los servicios seguir activos.
pub unsafe fn display(services: *const BootServices) -> Option<Display> {
    let mut interface: *const c_void = core::ptr::null();
    // SAFETY: protocolo y estructuras entregados por el firmware.
    unsafe {
        let status =
            ((*services).locate_protocol)(&GRAPHICS_OUTPUT, core::ptr::null(), &mut interface);
        if status != 0 || interface.is_null() {
            return None;
        }
        let output = interface.cast::<GraphicsOutput>();
        use_native(services, output);
        let mode = &*(*output).mode;
        let info = &*mode.info;
        // 0 = RGB, 1 = BGR; otros formatos no tienen memoria lineal simple.
        let bytes = u64::from(info.stride) * u64::from(info.height) * 4;
        (info.format <= 1 && info.width <= info.stride && bytes <= mode.size as u64).then_some(
            Display {
                base: mode.base,
                width: info.width,
                height: info.height,
                stride: info.stride,
                bgr: info.format == 1,
            },
        )
    }
}

/// Base y bytes que ocupa esta imagen en memoria.
///
/// # Safety
/// `services` e `image` deben ser válidos y los servicios seguir activos.
pub unsafe fn loaded_image(services: *const BootServices, image: Handle) -> Option<(u64, u64)> {
    let mut interface: *const c_void = core::ptr::null();
    // SAFETY: garantizado por el llamador.
    unsafe {
        let status = ((*services).handle_protocol)(image, &LOADED_IMAGE, &mut interface);
        (status == 0 && !interface.is_null()).then(|| {
            let loaded = &*interface.cast::<LoadedImage>();
            (loaded.image_base as u64, loaded.image_size)
        })
    }
}

pub struct MemoryMap<'a> {
    bytes: &'a [u8],
    stride: usize,
}

/// Obtiene el mapa final y abandona los servicios de arranque.
///
/// # Safety
/// `services` e `image` deben ser los del firmware. Tras un `Ok`, no se puede
/// volver a usar ningún servicio de arranque.
pub unsafe fn exit_boot_services<'a>(
    services: *const BootServices,
    image: Handle,
    buffer: &'a mut [u8],
) -> Result<MemoryMap<'a>, Status> {
    let mut last_error = 0;
    // La clave puede caducar entre ambas llamadas; la especificación pide reintentar.
    for _ in 0..4 {
        let (mut size, mut key, mut stride, mut version) = (buffer.len(), 0, 0, 0);
        // SAFETY: el búfer y los punteros de salida son válidos.
        unsafe {
            let status = ((*services).get_memory_map)(
                &mut size,
                buffer.as_mut_ptr(),
                &mut key,
                &mut stride,
                &mut version,
            );
            if status != 0 {
                return Err(status);
            }
            last_error = ((*services).exit_boot_services)(image, key);
        }
        if last_error == 0 {
            return Ok(MemoryMap {
                bytes: &buffer[..size],
                stride,
            });
        }
    }
    Err(last_error)
}

/// # Safety
/// `system_table` debe ser la del firmware.
pub unsafe fn runtime_services(system_table: *const SystemTable) -> u64 {
    // SAFETY: la garantiza quien llama.
    unsafe { (*system_table).runtime_services as u64 }
}

/// Los trozos de código de los servicios de ejecución. Falso si no caben o hay
/// algo suyo por encima de 4 GiB, que no se mapea.
pub fn runtime_code(map: &MemoryMap, out: &mut [(u64, u64)]) -> bool {
    let mut count = 0;
    for descriptor in map.bytes.chunks_exact(map.stride) {
        let word = |offset: usize| {
            let mut bytes = [0; 8];
            bytes.copy_from_slice(&descriptor[offset..offset + 8]);
            u64::from_le_bytes(bytes)
        };
        let kind = word(0) as u32;
        let (start, end) = (word(8), word(8) + word(24) * 4096);
        if matches!(kind, 5 | 6) && end > 1 << 32 {
            return false;
        }
        if kind == 5 {
            let Some(slot) = out.get_mut(count) else {
                return false;
            };
            *slot = (start, end);
            count += 1;
        }
    }
    count > 0
}

/// Traduce los descriptores UEFI al formato del kernel, uniendo contiguos.
/// Devuelve `None` si no caben.
pub fn convert_map(map: &MemoryMap, out: &mut [MemoryRegion]) -> Option<usize> {
    let mut count: usize = 0;
    for descriptor in map.bytes.chunks_exact(map.stride) {
        let word = |offset: usize| {
            let mut bytes = [0; 8];
            bytes.copy_from_slice(&descriptor[offset..offset + 8]);
            u64::from_le_bytes(bytes)
        };
        let kind = match word(0) as u32 {
            1 | 2 => RegionKind::Kernel, // LoaderCode, LoaderData
            3 | 4 => RegionKind::BootReclaimable,
            7 => RegionKind::Usable,
            _ => RegionKind::Reserved,
        };
        let (start, pages) = (word(8), word(24));
        if let Some(last) = count.checked_sub(1).map(|i| &mut out[i])
            && last.kind == kind
            && last.start + last.pages * 4096 == start
        {
            last.pages += pages;
            continue;
        }
        *out.get_mut(count)? = MemoryRegion::new(start, pages, kind);
        count += 1;
    }
    Some(count)
}
