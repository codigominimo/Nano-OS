//! El ancla del registro de seguridad en una variable UEFI: vive en la memoria
//! no volátil de la placa, así que no se cambia editando el disco.
//!
//! Los servicios de ejecución del firmware se llaman con la identidad, sin
//! `SetVirtualAddressMap`, y con las interrupciones apagadas. Su código queda
//! mapeado ejecutable y con escritura.

use crate::Exclusive;
use core::arch::asm;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use nano_kernel::audit::Anchor;

/// Trozos de código del firmware que se admiten.
pub const RANGES: usize = 8;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const VENDOR: Guid = Guid(
    0x6E61_6E6F,
    0x5345,
    0x4355,
    [0x9A, 0x1C, 0x4F, 0x2B, 0x7D, 0x10, 0x52, 0x01],
);

/// `NanoSecurityLog`, en UCS-2 y acabado en cero.
static NAME: [u16; 16] = {
    let text = *b"NanoSecurityLog";
    let mut wide = [0; 16];
    let mut i = 0;
    while i < text.len() {
        wide[i] = text[i] as u16;
        i += 1;
    }
    wide
};

/// No volátil, visible al arrancar y en ejecución.
const ATTRIBUTES: u32 = 1 | 2 | 4;
const BYTES: usize = 72;

type Get =
    unsafe extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut c_void) -> usize;
type Set = unsafe extern "efiapi" fn(*const u16, *const Guid, u32, usize, *const c_void) -> usize;

/// La cabecera y las seis funciones que van antes.
#[repr(C)]
struct RuntimeServices {
    header: [u64; 3],
    before: [usize; 6],
    get_variable: Get,
    next_name: usize,
    set_variable: Set,
}

const _: () = assert!(core::mem::offset_of!(RuntimeServices, set_variable) == 88);

/// La tabla de servicios, o 0 si no se puede usar.
static TABLE: Exclusive<u64> = Exclusive(UnsafeCell::new(0));

pub struct Nvram(*const RuntimeServices);

/// Anota la tabla del firmware.
///
/// # Safety
/// Una sola vez, antes de que haya procesos, con su código mapeado.
pub unsafe fn keep(table: u64) {
    // SAFETY: nadie la lee todavía.
    unsafe { *TABLE.0.get() = table };
}

pub fn anchor() -> Option<Nvram> {
    // SAFETY: solo se escribe al arrancar.
    let table = unsafe { *TABLE.0.get() };
    (table != 0).then_some(Nvram(table as *const RuntimeServices))
}

/// Ejecuta `call` sin interrupciones.
fn quiet<T>(call: impl FnOnce() -> T) -> T {
    let flags: u64;
    // SAFETY: guardar las banderas y apagar las interrupciones.
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    let result = call();
    if flags & (1 << 9) != 0 {
        // SAFETY: estaban encendidas.
        unsafe { asm!("sti", options(nomem, nostack)) };
    }
    result
}

impl Anchor for Nvram {
    fn load(&mut self) -> Option<(u64, [u8; 64])> {
        let mut data = [0_u8; BYTES];
        let (mut size, mut attributes) = (BYTES, 0);
        let status = quiet(|| {
            // SAFETY: tabla del firmware; los punteros son válidos y `size` acota.
            unsafe {
                ((*self.0).get_variable)(
                    NAME.as_ptr(),
                    &VENDOR,
                    &mut attributes,
                    &mut size,
                    data.as_mut_ptr().cast(),
                )
            }
        });
        if status != 0 || size != BYTES {
            return None;
        }
        let (lines, link) = data.split_first_chunk()?;
        Some((u64::from_le_bytes(*lines), *link.first_chunk()?))
    }

    fn store(&mut self, lines: u64, link: &[u8; 64]) -> bool {
        let mut data = [0_u8; BYTES];
        data[..8].copy_from_slice(&lines.to_le_bytes());
        data[8..].copy_from_slice(link);
        let status = quiet(|| {
            // SAFETY: tabla del firmware; los punteros y el tamaño son válidos.
            unsafe {
                ((*self.0).set_variable)(
                    NAME.as_ptr(),
                    &VENDOR,
                    ATTRIBUTES,
                    BYTES,
                    data.as_ptr().cast(),
                )
            }
        });
        status == 0
    }
}
