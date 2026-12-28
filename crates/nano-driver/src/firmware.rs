//! Firmware que un controlador pide al kernel: un paquete firmado más, de los
//! que trae el medio. No se descarga del repositorio.

use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use nano_kernel::package;

pub type Verify = fn(&[u8], &[u8; package::SIGNATURE_BYTES]) -> bool;

static DATA: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static LENGTH: AtomicUsize = AtomicUsize::new(0);
static VERIFY: AtomicUsize = AtomicUsize::new(0);

/// El kernel ofrece `packages` mientras carga controladores.
///
/// # Safety
/// `packages` debe seguir vivo e intacto hasta [`withdraw`].
pub unsafe fn provide(packages: &[u8], verify: Verify) {
    VERIFY.store(verify as usize, Ordering::Relaxed);
    LENGTH.store(packages.len(), Ordering::Relaxed);
    DATA.store(packages.as_ptr().cast_mut(), Ordering::Release);
}

pub fn withdraw() {
    DATA.store(core::ptr::null_mut(), Ordering::Release);
}

/// El contenido del firmware `name`, si está y su firma es buena.
fn find(name: &str) -> Option<&'static [u8]> {
    let data = DATA.load(Ordering::Acquire);
    let verify = VERIFY.load(Ordering::Relaxed);
    if data.is_null() || verify == 0 {
        return None;
    }
    // SAFETY: lo garantiza quien llamó a `provide`, que también escribió un
    // `Verify`.
    let (packages, verify) = unsafe {
        (
            core::slice::from_raw_parts(data, LENGTH.load(Ordering::Relaxed)),
            core::mem::transmute::<usize, Verify>(verify),
        )
    };
    let found = package::find(packages, name, package::ARCH_FIRMWARE)?;
    let found = package::driver(found, package::ARCH_FIRMWARE, verify).ok()?;
    (found.name == name).then_some(found.data)
}

/// El `firmware` que presta el kernel. Nulo si no lo hay; lo devuelto solo vale
/// mientras arranca el controlador.
///
/// # Safety
/// `name` son `name_length` bytes legibles y `length` se puede escribir.
pub unsafe extern "C" fn request(
    _: *mut c_void,
    name: *const u8,
    name_length: usize,
    length: *mut usize,
) -> *const u8 {
    // SAFETY: el controlador pasa un nombre suyo de `name_length` bytes.
    let name = unsafe { core::slice::from_raw_parts(name, name_length) };
    let found = core::str::from_utf8(name).ok().and_then(find);
    let (data, size) = found.map_or((core::ptr::null(), 0), |f| (f.as_ptr(), f.len()));
    // SAFETY: `length` apunta a una variable del controlador.
    unsafe { length.write(size) };
    data
}

/// El lado del controlador.
pub fn load<'a>(host: &'a crate::Host, name: &str) -> Option<&'a [u8]> {
    let mut length = 0;
    // SAFETY: nombre y longitud propios.
    let data = unsafe { (host.firmware)(host.context, name.as_ptr(), name.len(), &mut length) };
    // SAFETY: el kernel devuelve `length` bytes que viven durante la llamada.
    (!data.is_null()).then(|| unsafe { core::slice::from_raw_parts(data, length) })
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn package(name: &str, arch: u16, data: &[u8]) -> Vec<u8> {
        let mut out = package::MAGIC.to_vec();
        let mut padded = [0; 16];
        padded[..name.len()].copy_from_slice(name.as_bytes());
        out.extend(padded);
        for half in [1, 0, 0, arch] {
            out.extend(u16::to_le_bytes(half));
        }
        out.extend((data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out.extend([0; package::SIGNATURE_BYTES]);
        out
    }

    #[test]
    fn gives_only_signed_firmware_while_offered() {
        let mut bundle = package("disk", package::ARCH_X86_64_DRIVER, b"code");
        bundle.extend(package("card", package::ARCH_FIRMWARE, b"blob"));
        assert_eq!(find("card"), None);
        // SAFETY: `bundle` vive hasta `withdraw`.
        unsafe { provide(&bundle, |_, _| true) };
        assert_eq!(find("card"), Some(&b"blob"[..]));
        assert_eq!(find("disk"), None);
        // SAFETY: como arriba.
        unsafe { provide(&bundle, |_, _| false) };
        assert_eq!(find("card"), None);
        withdraw();
    }
}
