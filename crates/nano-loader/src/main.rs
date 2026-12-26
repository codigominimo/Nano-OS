//! Cargador de los sistemas instalados. Lee `STATE`: un sistema nuevo se
//! prueba una sola vez y, si no llega a confirmarse, se vuelve al anterior.
//! Cada sistema es un volumen completo, así que encuentra sus ficheros igual
//! que si arrancara solo. No se actualiza nunca.
#![no_std]
#![no_main]

#[path = "../../nano-kernel/src/boot_state.rs"]
mod boot_state;
#[path = "../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

use boot_state::State;

use core::ffi::c_void;
use core::ptr::{null, null_mut};

type Handle = *mut c_void;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const LOADED_IMAGE: Guid = Guid(
    0x5B1B_31A1,
    0x9562,
    0x11D2,
    [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);
const DEVICE_PATH: Guid = Guid(
    0x0957_6E91,
    0x6D3F,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);
const FILE_SYSTEM: Guid = Guid(
    0x964E_5B22,
    0x6459,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);
const BLOCK_IO: Guid = Guid(
    0x964E_5B21,
    0x6459,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);
/// Opciones con las que el kernel sabe que está a prueba.
static CANDIDATE: [u8; 4] = *b"CAND";
const BY_PROTOCOL: u32 = 2;
/// Particiones de los sistemas A y B.
const SYSTEMS: [u32; 2] = [2, 3];
const EXECUTABLE: &str = "\\EFI\\BOOT\\BOOTX64.EFI";
const PATH_BYTES: usize = 512;

type HandleProtocol = extern "efiapi" fn(Handle, *const Guid, *mut *const u8) -> usize;
type LocateHandleBuffer =
    extern "efiapi" fn(u32, *const Guid, *const c_void, *mut usize, *mut *const Handle) -> usize;
type LoadImage = extern "efiapi" fn(u8, Handle, *const u8, *const u8, usize, *mut Handle) -> usize;
type StartImage = extern "efiapi" fn(Handle, *mut usize, *mut *const u16) -> usize;
type Blocks = extern "efiapi" fn(*const u8, u32, u64, usize, *mut u8) -> usize;
type Flush = extern "efiapi" fn(*const u8) -> usize;
type OutputString = extern "efiapi" fn(*const c_void, *const u16) -> usize;

/// # Safety
/// `at` debe ser una dirección legible de una tabla del firmware.
unsafe fn pointer(at: *const u8, offset: usize) -> *const u8 {
    // SAFETY: garantizado por el llamador.
    unsafe { at.add(offset).cast::<*const u8>().read_unaligned() }
}

fn say(system: *const u8, text: &str) {
    let mut wide = [0u16; 64];
    for (to, from) in wide.iter_mut().zip(text.bytes().take(63)) {
        *to = u16::from(from);
    }
    // SAFETY: `ConOut` de la tabla del sistema y su segunda función.
    unsafe {
        let console = pointer(system, 64);
        let output: OutputString = core::mem::transmute(pointer(console, 8));
        output(console.cast(), wide.as_ptr());
    }
}

/// Longitud del nodo que empieza en `at`.
///
/// # Safety
/// `at` debe ser un nodo de una ruta de dispositivo del firmware.
unsafe fn length(at: *const u8) -> usize {
    // SAFETY: todo nodo tiene una cabecera de cuatro bytes.
    unsafe { usize::from(u16::from_le_bytes([*at.add(2), *at.add(3)])) }
}

/// Posición del nodo de partición de disco duro y su número.
///
/// # Safety
/// `path` debe ser una ruta de dispositivo terminada.
unsafe fn partition(path: *const u8) -> Option<(usize, u32)> {
    let mut at = 0;
    // SAFETY: se avanza nodo a nodo hasta el final.
    unsafe {
        while *path.add(at) != 0x7F && length(path.add(at)) >= 4 {
            if *path.add(at) == 4 && *path.add(at + 1) == 1 {
                return Some((at, path.add(at + 4).cast::<u32>().read_unaligned()));
            }
            at += length(path.add(at));
        }
    }
    None
}

#[repr(C, align(4096))]
struct Sector([u8; boot_state::BYTES]);

/// Lee `STATE` o, con `new`, lo escribe: nuestra partición es la del cargador.
///
/// # Safety
/// `system` es la tabla del sistema que recibió `efi_main`.
unsafe fn state(image: Handle, system: *const u8, new: Option<State>) -> Option<State> {
    // SAFETY: protocolos del firmware en sus posiciones de la especificación.
    unsafe {
        let services = pointer(system, 96);
        let protocol: HandleProtocol = core::mem::transmute(pointer(services, 152));
        let find = |handle, guid: &Guid| {
            let mut found = null();
            (protocol(handle, guid, &mut found) == 0).then_some(found)
        };
        let device = pointer(find(image, &LOADED_IMAGE)?, 24).cast_mut().cast();
        let block = find(device, &BLOCK_IO)?;
        let media = pointer(block, 8);
        let id = media.cast::<u32>().read();
        if media.add(12).cast::<u32>().read() as usize != boot_state::BYTES {
            return None;
        }
        let at = boot_state::SECTOR_IN_ESP;
        let mut sector = Sector([0; boot_state::BYTES]);
        match new {
            Some(new) => {
                let write: Blocks = core::mem::transmute(pointer(block, 32));
                let flush: Flush = core::mem::transmute(pointer(block, 40));
                sector.0 = new.encode();
                let done = write(block, id, at, boot_state::BYTES, sector.0.as_mut_ptr()) == 0
                    && flush(block) == 0;
                done.then_some(new)
            }
            None => {
                let read: Blocks = core::mem::transmute(pointer(block, 24));
                let done = read(block, id, at, boot_state::BYTES, sector.0.as_mut_ptr()) == 0;
                State::decode(&sector.0).filter(|_| done)
            }
        }
    }
}

/// Arranca el sistema de la partición `number` de nuestro mismo disco.
///
/// # Safety
/// `system` es la tabla del sistema que recibió `efi_main`.
unsafe fn start(image: Handle, system: *const u8, number: u32, trial: bool) -> Option<()> {
    // SAFETY: servicios de arranque en sus posiciones de la especificación, y
    // rutas de dispositivo que entrega el propio firmware.
    unsafe {
        let services = pointer(system, 96);
        let protocol: HandleProtocol = core::mem::transmute(pointer(services, 152));
        let load: LoadImage = core::mem::transmute(pointer(services, 200));
        let run: StartImage = core::mem::transmute(pointer(services, 208));
        let locate: LocateHandleBuffer = core::mem::transmute(pointer(services, 312));
        let find = |handle, guid: &Guid| {
            let mut found = null();
            (protocol(handle, guid, &mut found) == 0).then_some(found)
        };
        let loaded = find(image, &LOADED_IMAGE)?;
        let device = pointer(loaded, 24).cast_mut().cast();
        let own = find(device, &DEVICE_PATH)?;
        let (disk, _) = partition(own)?;

        let (mut count, mut handles) = (0, null());
        if locate(BY_PROTOCOL, &FILE_SYSTEM, null(), &mut count, &mut handles) != 0 {
            return None;
        }
        for index in 0..count {
            let Some(path) = find(*handles.add(index), &DEVICE_PATH) else {
                continue;
            };
            // El mismo disco: todo lo anterior al nodo de partición coincide.
            let same = partition(path) == Some((disk, number))
                && (0..disk).all(|at| *path.add(at) == *own.add(at));
            if !same {
                continue;
            }
            let prefix = disk + length(path.add(disk));
            let name = 4 + 2 * (EXECUTABLE.len() + 1);
            if prefix + name + 4 > PATH_BYTES {
                return None;
            }
            let mut full = [0u8; PATH_BYTES];
            for (at, byte) in full.iter_mut().enumerate().take(prefix) {
                *byte = *path.add(at);
            }
            // Nodo de fichero (4.4) con el nombre en UTF-16, y el final.
            full[prefix..prefix + 4].copy_from_slice(&[4, 4, name as u8, 0]);
            for (at, byte) in EXECUTABLE.bytes().enumerate() {
                full[prefix + 4 + 2 * at] = byte;
            }
            full[prefix + name..prefix + name + 4].copy_from_slice(&[0x7F, 0xFF, 4, 0]);
            let mut child = null_mut();
            if load(0, image, full.as_ptr(), null(), 0, &mut child) == 0 {
                if trial {
                    // Campos `LoadOptionsSize` y `LoadOptions`.
                    let options = find(child, &LOADED_IMAGE)?.cast_mut();
                    options.add(48).cast::<u32>().write(CANDIDATE.len() as u32);
                    options
                        .add(56)
                        .cast::<*const u8>()
                        .write(CANDIDATE.as_ptr());
                }
                run(child, null_mut(), null_mut());
            }
            return None;
        }
    }
    None
}

#[unsafe(no_mangle)]
extern "efiapi" fn efi_main(image: Handle, system: *const u8) -> usize {
    say(system, "NANO loader\r\n");
    let boot = |slot: u8, trial| {
        // SAFETY: la tabla que entrega el firmware. Un sistema que arranca no
        // vuelve.
        unsafe { start(image, system, SYSTEMS[usize::from(slot)], trial) };
    };
    // SAFETY: ídem.
    let saved = unsafe { state(image, system, None) };
    let mut active = 0;
    if let Some(saved) = saved {
        active = saved.active;
        let (slot, new, trial) = boot_state::choose(saved);
        // SAFETY: ídem. Sin apuntar la prueba, no se prueba.
        let noted = new.is_none_or(|new| unsafe { state(image, system, Some(new)) }.is_some());
        if trial && noted {
            say(system, "NANO loader.trial\r\n");
            boot(slot, true);
            // Ni siquiera arrancó.
            let dropped = State {
                candidate: None,
                tried: false,
                ..saved
            };
            // SAFETY: ídem.
            unsafe { state(image, system, Some(dropped)) };
        }
    }
    boot(active, false);
    boot(1 - active, false);
    say(system, "NANO loader.failed no hay sistema que arrancar\r\n");
    1
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
