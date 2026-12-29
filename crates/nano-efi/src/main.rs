//! Aplicación UEFI para ARM64 y RISC-V: lleva el kernel dentro, toma del
//! firmware el árbol de dispositivos y el mapa de memoria, sale de sus
//! servicios y salta. Sin árbol de dispositivos (solo ACPI) no arranca.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(target_os = "none")]
mod boot {
    use core::arch::asm;
    use core::cell::UnsafeCell;
    use core::ffi::c_void;

    #[path = "../../../nano-kernel/src/fdt_reserve.rs"]
    mod fdt_reserve;

    /// El kernel en memoria, desde su base; lo prepara `xtask`.
    static KERNEL: &[u8] = include_bytes!(env!("NANO_KERNEL"));
    #[cfg(target_arch = "aarch64")]
    const BASE: u64 = 0x4020_0000;
    #[cfg(target_arch = "riscv64")]
    const BASE: u64 = 0x8020_0000;

    const DEVICE_TREE: [u8; 16] = [
        0xD5, 0x21, 0xB6, 0xB1, 0x9C, 0xF1, 0xA5, 0x41, 0x83, 0x0B, 0xD9, 0x15, 0x2C, 0x69, 0xAA,
        0xE0,
    ];
    const LOADED_IMAGE: [u8; 16] = [
        0xA1, 0x31, 0x1B, 0x5B, 0x62, 0x95, 0xD2, 0x11, 0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72,
        0x3B,
    ];
    const BLOCK_IO: [u8; 16] = [
        0x21, 0x5B, 0x4E, 0x96, 0x59, 0x64, 0xD2, 0x11, 0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72,
        0x3B,
    ];
    const ANY_ADDRESS: u32 = 0;
    const BY_ADDRESS: u32 = 2;
    const LOADER_DATA: u32 = 2;
    const MAX_RESERVED: usize = 14;

    #[repr(C, align(4096))]
    struct Buffer<const N: usize>(UnsafeCell<[u8; N]>);
    // SAFETY: un solo procesador y un solo uso.
    unsafe impl<const N: usize> Sync for Buffer<N> {}
    static MAP: Buffer<32768> = Buffer(UnsafeCell::new([0; 32768]));
    static TREE: Buffer<65536> = Buffer(UnsafeCell::new([0; 65536]));

    type AllocatePages = extern "efiapi" fn(u32, u32, usize, *mut u64) -> usize;
    type GetMemoryMap =
        extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> usize;
    type ExitBootServices = extern "efiapi" fn(*mut c_void, usize) -> usize;
    type HandleProtocol = extern "efiapi" fn(u64, *const [u8; 16], *mut u64) -> usize;
    type ReadBlocks = extern "efiapi" fn(u64, u32, u64, usize, *mut u8) -> usize;
    type OutputString = extern "efiapi" fn(u64, *const u16) -> usize;

    /// # Safety
    /// `at` debe ser una dirección legible de una tabla del firmware.
    unsafe fn read(at: u64) -> u64 {
        // SAFETY: garantizado por el llamador.
        unsafe { (at as *const u64).read_unaligned() }
    }

    fn say(system: u64, text: &str) {
        let mut wide = [0u16; 80];
        for (to, from) in wide.iter_mut().zip(text.bytes().take(79)) {
            *to = u16::from(from);
        }
        // SAFETY: `ConOut` de la tabla del sistema y su segunda función.
        unsafe {
            let console = read(system + 64);
            let output: OutputString = core::mem::transmute(read(console + 8));
            output(console, wide.as_ptr());
        }
    }

    /// El árbol de dispositivos que publica el firmware.
    fn device_tree(system: u64) -> Option<&'static [u8]> {
        // SAFETY: recorre la tabla de configuración con su número de entradas.
        unsafe {
            let (count, table) = (read(system + 104), read(system + 112));
            for index in 0..count {
                let entry = table + index * 24;
                if *(entry as *const [u8; 16]) != DEVICE_TREE {
                    continue;
                }
                let at = read(entry + 16) as *const u8;
                let length = u32::from_be(at.add(4).cast::<u32>().read_unaligned()) as usize;
                return (length <= 4 << 20).then(|| core::slice::from_raw_parts(at, length));
            }
        }
        None
    }

    /// Reúne los tramos del mapa que el kernel no puede usar.
    fn reserved(map: &[u8], stride: usize, out: &mut [(u64, u64)]) -> Option<usize> {
        let mut count = 0;
        for entry in map.chunks_exact(stride) {
            let kind = u32::from_le_bytes(*entry.first_chunk()?);
            // Libres al salir (cargador, servicios de arranque y memoria
            // convencional) o registros de dispositivos.
            if matches!(kind, 1..=4 | 7 | 11 | 12) {
                continue;
            }
            let start = u64::from_le_bytes(*entry.get(8..)?.first_chunk()?);
            let pages = u64::from_le_bytes(*entry.get(24..)?.first_chunk()?);
            let end = start + pages * 4096;
            match out[..count].iter_mut().find(|r| r.0 <= end && r.1 >= start) {
                Some(range) => *range = (range.0.min(start), range.1.max(end)),
                None => {
                    *out.get_mut(count)? = (start, end);
                    count += 1;
                }
            }
        }
        Some(count)
    }

    /// Copia en memoria el volumen del que se arrancó: dirección y longitud.
    fn boot_volume(image: u64, system: u64, allocate: AllocatePages) -> Option<(u64, u64)> {
        // SAFETY: `HandleProtocol` de los servicios de arranque, y campos de los
        // protocolos en sus posiciones de la especificación.
        unsafe {
            let services = read(system + 96);
            let protocol: HandleProtocol = core::mem::transmute(read(services + 152));
            let find = |handle, guid: &[u8; 16]| {
                let mut found = 0;
                (protocol(handle, guid, &mut found) == 0).then_some(found)
            };
            let device = read(find(image, &LOADED_IMAGE)? + 24);
            let block = find(device, &BLOCK_IO)?;
            let media = read(block + 8);
            let id = read(media) as u32;
            let size = read(media + 8) >> 32;
            let device_bytes = read(media + 24).checked_add(1)?.checked_mul(size)?;
            if device_bytes == 0 || size == 0 || size > 4096 {
                return None;
            }
            let load: ReadBlocks = core::mem::transmute(read(block + 24));
            // El volumen dice cuánto ocupa; la partición puede ser mayor.
            let mut first = 0;
            if allocate(ANY_ADDRESS, LOADER_DATA, 1, &mut first) != 0
                || load(block, id, 0, size as usize, first as *mut u8) != 0
            {
                return None;
            }
            let boot = core::slice::from_raw_parts(first as *const u8, 512);
            let sectors = match u16::from_le_bytes([boot[19], boot[20]]) {
                0 => u32::from_le_bytes([boot[32], boot[33], boot[34], boot[35]]).into(),
                short => u64::from(short),
            };
            if boot[510..] != [0x55, 0xAA] || sectors == 0 {
                return None;
            }
            let bytes = (sectors * 512).next_multiple_of(size).min(device_bytes);
            let mut at = 0;
            let pages = bytes.div_ceil(4096) as usize;
            if allocate(ANY_ADDRESS, LOADER_DATA, pages, &mut at) != 0 {
                return None;
            }
            (load(block, id, 0, bytes as usize, at as *mut u8) == 0).then_some((at, bytes))
        }
    }

    fn start(image: *mut c_void, system: u64) -> Result<(), &'static str> {
        let blob = device_tree(system).ok_or("no device tree")?;
        // SAFETY: servicios de arranque de la tabla del sistema, en sus
        // posiciones de la especificación.
        let (allocate, map_of, leave) = unsafe {
            let services = read(system + 96);
            (
                core::mem::transmute::<u64, AllocatePages>(read(services + 40)),
                core::mem::transmute::<u64, GetMemoryMap>(read(services + 56)),
                core::mem::transmute::<u64, ExitBootServices>(read(services + 232)),
            )
        };
        let mut at = BASE;
        let pages = KERNEL.len().div_ceil(4096);
        if allocate(BY_ADDRESS, LOADER_DATA, pages, &mut at) != 0 {
            return Err("the kernel memory is taken");
        }
        // SAFETY: páginas recién reservadas, sin nada más en ellas.
        unsafe { core::ptr::copy_nonoverlapping(KERNEL.as_ptr(), at as *mut u8, KERNEL.len()) };

        let volume = boot_volume(image as u64, system, allocate);
        // SAFETY: búferes propios, usados solo aquí.
        let (map, tree) = unsafe { (&mut *MAP.0.get(), &mut *TREE.0.get()) };
        let (mut size, mut key, mut stride, mut version) = (map.len(), 0, 0, 0);
        if map_of(
            &mut size,
            map.as_mut_ptr(),
            &mut key,
            &mut stride,
            &mut version,
        ) != 0
            || stride < 40
        {
            return Err("no memory map");
        }
        let mut ranges = [(0, 0); MAX_RESERVED];
        let count = reserved(&map[..size], stride, &mut ranges).ok_or("mapa muy fragmentado")?;
        let length = fdt_reserve::with_reservations(blob, &ranges[..count], volume, tree)
            .ok_or("invalid device tree")?;
        // Sin nada entre el mapa y la salida: la clave debe seguir valiendo.
        if leave(image, key) != 0 {
            return Err("the firmware does not release the machine");
        }
        jump(
            tree.as_ptr() as u64,
            length as u64,
            volume.unwrap_or_default(),
        )
    }

    /// Deja la máquina como la espera el kernel (sin paginación ni
    /// interrupciones) y entra en él.
    #[cfg(target_arch = "aarch64")]
    fn jump(tree: u64, length: u64, volume: (u64, u64)) -> ! {
        // SAFETY: lo escrito se lleva a memoria antes de apagar las cachés, y a
        // partir de ahí no se toca la pila. El código está en identidad.
        unsafe {
            asm!("msr daifset, #0xf", "msr cntv_ctl_el0, xzr");
            for (start, size) in [(BASE, KERNEL.len() as u64), (tree, length), volume] {
                for line in (start & !63..start + size).step_by(16) {
                    asm!("dc civac, {}", in(reg) line);
                }
            }
            asm!(
                // El propio tramo final también a memoria.
                "adr x9, 1f",
                "add x10, x9, #512",
                "1:",
                "dc civac, x9",
                "add x9, x9, #16",
                "cmp x9, x10",
                "b.lo 1b",
                "dsb sy",
                "mrs x9, CurrentEL",
                "cmp x9, #8",
                "b.eq 2f",
                // En EL1: fuera MMU, alineación, caché de datos, alineación
                // de pila y WXN.
                "mrs x9, sctlr_el1",
                "bic x9, x9, #0xf",
                "bic x9, x9, #0x80000",
                "msr sctlr_el1, x9",
                "isb",
                "tlbi vmalle1",
                "ic iallu",
                "dsb sy",
                "isb",
                "br x1",
                // En EL2: lo mismo, y se baja a EL1 en AArch64, con el
                // temporizador y los identificadores a su alcance y sin trampas.
                "2:",
                "mrs x9, sctlr_el2",
                "bic x9, x9, #0xf",
                "bic x9, x9, #0x80000",
                "msr sctlr_el2, x9",
                "isb",
                "mov x9, #0x80000000",
                "msr hcr_el2, x9",
                "isb",
                "mov x9, #3",
                "msr cnthctl_el2, x9",
                "msr cntvoff_el2, xzr",
                "mov x9, #0x33ff",
                "msr cptr_el2, x9",
                "msr hstr_el2, xzr",
                "msr vttbr_el2, xzr",
                "mrs x9, midr_el1",
                "msr vpidr_el2, x9",
                "mrs x9, mpidr_el1",
                "msr vmpidr_el2, x9",
                // SCTLR_EL1 con solo sus bits obligatorios.
                "movz x9, #0x0800",
                "movk x9, #0x30d0, lsl #16",
                "msr sctlr_el1, x9",
                "tlbi vmalle1",
                "ic iallu",
                "dsb sy",
                "isb",
                // EL1h con las interrupciones enmascaradas.
                "mov x9, #0x3c5",
                "msr spsr_el2, x9",
                "msr elr_el2, x1",
                "eret",
                in("x0") tree,
                in("x1") BASE,
                options(noreturn),
            )
        }
    }
    #[cfg(target_arch = "riscv64")]
    fn jump(tree: u64, _length: u64, _volume: (u64, u64)) -> ! {
        // SAFETY: el firmware deja todo en identidad.
        unsafe {
            asm!(
                "csrci sstatus, 2",
                "csrw sie, zero",
                "fence",
                "csrw satp, zero",
                "sfence.vma",
                "fence.i",
                "jr {entry}",
                entry = in(reg) BASE,
                in("a0") 0,
                in("a1") tree,
                options(noreturn),
            )
        }
    }

    #[unsafe(no_mangle)]
    extern "efiapi" fn efi_main(image: *mut c_void, system: u64) -> usize {
        say(system, "NANO efi\r\n");
        #[cfg(target_arch = "aarch64")]
        {
            let level: u64;
            // SAFETY: lectura del nivel de excepción.
            unsafe { asm!("mrs {}, CurrentEL", out(reg) level) };
            match level >> 2 & 3 {
                1 => say(system, "NANO efi level=1\r\n"),
                2 => say(system, "NANO efi level=2\r\n"),
                _ => {
                    say(system, "NANO efi.failed unsupported exception level\r\n");
                    return 1;
                }
            }
        }
        if let Err(reason) = start(image, system) {
            say(system, "NANO efi.failed ");
            say(system, reason);
            say(system, "\r\n");
        }
        1
    }

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo) -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
}
