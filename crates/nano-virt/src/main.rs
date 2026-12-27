//! Arranque en las máquinas `virt` de QEMU para ARM64 y RISC-V: la batería
//! básica (excepciones, memoria, heap, paginación y temporizador).
#![no_std]
#![no_main]

extern crate alloc;

#[cfg_attr(target_arch = "aarch64", path = "aarch64.rs")]
#[cfg_attr(target_arch = "riscv64", path = "riscv64.rs")]
mod arch;
mod devices;
#[path = "../../nano-boot/src/heap.rs"]
mod heap;
mod repo;
mod setup;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::hint::black_box;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use nano_kernel::fat;
use nano_kernel::fdt::{self, Machine};
use nano_kernel::memory::{FrameAllocator, MemoryRegion, PAGE_SIZE, RegionKind};
use nano_kernel::paging39::{self, BLOCK, Kind, PAGE, Tables};
use nano_kernel::shell::{Command, Shell};
use nano_kernel::{BOOT_INFO_VERSION, BootInfo};

const HZ: u64 = 100;
const MAX_REGIONS: usize = 64;
const SUCCESS: u32 = 33;
const FAILURE: u32 = 35;

struct Exclusive<T>(UnsafeCell<T>);
// SAFETY: una sola CPU activa y el kernel no es reentrante.
unsafe impl<T> Sync for Exclusive<T> {}

static REGIONS: Exclusive<[MemoryRegion; MAX_REGIONS]> = Exclusive(UnsafeCell::new(
    [MemoryRegion::new(0, 0, RegionKind::Reserved); MAX_REGIONS],
));
pub static TICKS: AtomicU64 = AtomicU64::new(0);
pub static BREAKPOINT_SEEN: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    static __image_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __guard: u8;
    static __stack_top: u8;
    static __image_end: u8;
}

/// Direcciones de los símbolos del enlazador.
struct Image {
    start: u64,
    text_end: u64,
    rodata_end: u64,
    guard: u64,
    stack_top: u64,
    end: u64,
}

fn image() -> Image {
    Image {
        start: (&raw const __image_start) as u64,
        text_end: (&raw const __text_end) as u64,
        rodata_end: (&raw const __rodata_end) as u64,
        guard: (&raw const __guard) as u64,
        stack_top: (&raw const __stack_top) as u64,
        end: (&raw const __image_end) as u64,
    }
}

pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        s.bytes().for_each(arch::put);
        Ok(())
    }
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {
        { let _ = writeln!($crate::Serial, $($arg)*); }
    };
}

fn fail(reason: &str) -> ! {
    println!("NANO FAIL {reason}");
    arch::exit(FAILURE)
}

/// Qué hizo el acceso que falló.
#[derive(Debug, Clone, Copy)]
pub enum Fault {
    Read,
    Write,
    Execute,
    Other,
}

/// Toda excepción inesperada acaba aquí.
pub fn fault(kind: Fault, address: u64, cause: u64) -> ! {
    let guard = image().guard;
    if (guard..guard + PAGE_SIZE).contains(&address) {
        println!("NANO stack.overflow");
    }
    println!("NANO EXCEPTION fault={kind:?} address={address:#x} cause={cause:#x}");
    arch::exit(FAILURE)
}

#[unsafe(no_mangle)]
extern "C" fn kernel_main(argument: u64) -> ! {
    arch::init_console();
    println!(
        "\nNANO boot version={} arch={}",
        env!("CARGO_PKG_VERSION"),
        arch::NAME
    );
    arch::breakpoint();
    if !BREAKPOINT_SEEN.load(Ordering::Relaxed) {
        fail("the breakpoint did not arrive");
    }
    println!("NANO cpu.exceptions=ok");

    let (machine, dtb, dtb_bytes) = read_machine(arch::device_tree(argument));
    let image = image();
    let mut frames = init_memory(&machine, &image, (dtb, dtb + dtb_bytes));
    check_frames(&mut frames);
    // SAFETY: una sola vez; aún sin paginación, las direcciones son físicas.
    if !unsafe { heap::init(&mut frames) } {
        fail("out of memory for the heap");
    }
    check_heap();
    println!("NANO mem.heap_kib={}", heap::BYTES / 1024);

    let pci = machine.pci.map(|host| (host.ecam, devices::assign(&host)));
    let mmio = pci.as_ref().map(|(ecam, found)| (*ecam, found.window));
    let (root, tables) = init_paging(&mut frames, &machine, &image, mmio);
    println!("NANO paging=ok");
    println!("NANO mem.page_tables_kib={}", tables * PAGE / 1024);

    check_timer(arch::timer_frequency(machine.timebase));
    // SAFETY: el cargador copió ahí el volumen; está apartado y mapeado.
    let volume = machine.boot_volume.map(|(at, length)| unsafe {
        core::slice::from_raw_parts(at as *const u8, length as usize)
    });
    if let Some((_, found)) = &pci {
        let khz = arch::timer_frequency(machine.timebase) / 1000;
        // El volumen manda sobre los argumentos de arranque.
        let repository = volume
            .and_then(|v| fat::read(v, b"REPO       "))
            .and_then(|text| core::str::from_utf8(text).ok())
            .map(str::trim)
            .or_else(|| machine.argument("nano.repo"))
            .unwrap_or_default();
        devices::start(found, &mut frames, root, khz, repository, volume);
    }
    selftest();
    // El sistema instalado se queda en la consola.
    if volume.and_then(|v| fat::read(v, b"SESSION    ")).is_some() {
        console(&frames, arch::timer_frequency(machine.timebase));
    }

    println!("NANO mem.free_kib={}", frames.free_bytes() / 1024);
    println!("NANO READY");
    arch::exit(SUCCESS)
}

/// La consola, por el puerto serie. Vuelve cuando se pide terminar.
fn console(frames: &FrameAllocator, frequency: u64) {
    let mut shell = Shell::default();
    println!("NANO shell=ready");
    shell.prompt(&mut Serial);
    // El temporizador despierta al procesador para mirar la entrada.
    arch::timer_start(frequency / HZ);
    loop {
        let Some(byte) = arch::get() else {
            arch::idle();
            continue;
        };
        let Some(command) = shell.feed(byte, &mut Serial) else {
            continue;
        };
        match command {
            Command::Memory => println!("NANO mem.free_kib={}", frames.free_bytes() / 1024),
            Command::Services => println!(
                "{}",
                nano_abi::tr!(
                    "no programs on this architecture yet",
                    "esta arquitectura aún no ejecuta programas"
                )
            ),
            Command::Reboot => println!(
                "{}",
                nano_abi::tr!(
                    "reboot is not supported on this machine yet",
                    "reiniciar aún no está disponible en esta máquina"
                )
            ),
            Command::Poweroff | Command::Exit => break,
        }
        shell.prompt(&mut Serial);
    }
    arch::timer_stop();
}

fn read_machine(dtb: u64) -> (Machine, u64, u64) {
    // SAFETY: el cargador deja ahí el árbol; la cabecera mide al menos 8 bytes.
    let header = unsafe { core::slice::from_raw_parts(dtb as *const u8, 8) };
    let Some(length) = fdt::total_size(header).filter(|&n| n <= 4 << 20) else {
        fail("no device tree");
    };
    // SAFETY: longitud declarada por el propio árbol, en RAM.
    let blob = unsafe { core::slice::from_raw_parts(dtb as *const u8, length) };
    match fdt::parse(blob) {
        Some(machine) if !machine.ram.as_slice().is_empty() => (machine, dtb, length as u64),
        _ => fail("invalid device tree"),
    }
}

fn init_memory(machine: &Machine, image: &Image, dtb: (u64, u64)) -> FrameAllocator<'static> {
    let reserved = machine.reserved.as_slice();
    let mut list = [(0, 0, RegionKind::Reserved); 19];
    for (out, &(start, end)) in list.iter_mut().zip(reserved) {
        *out = (start, end, RegionKind::Reserved);
    }
    let used = reserved.len();
    list[used] = (dtb.0, dtb.1, RegionKind::Reserved);
    list[used + 1] = (image.start, image.end, RegionKind::Kernel);
    // Se aparta, pero sigue mapeado: el instalador lo lee.
    let (volume, length) = machine.boot_volume.unwrap_or_default();
    list[used + 2] = (volume, volume.saturating_add(length), RegionKind::Reserved);

    // SAFETY: se ejecuta una sola vez.
    let regions = unsafe { &mut *REGIONS.0.get() };
    let Some(count) = fdt::regions(machine.ram.as_slice(), &list[..used + 3], regions) else {
        fail("memory map too large");
    };
    let regions: &'static [MemoryRegion] = &regions[..count];

    let words = FrameAllocator::bitmap_words(regions);
    let Some(home) = FrameAllocator::bitmap_home(regions) else {
        fail("out of memory for the frame map");
    };
    // SAFETY: memoria libre y alineada; se aparta abajo.
    let bitmap = unsafe { core::slice::from_raw_parts_mut(home as *mut u64, words) };
    let info = BootInfo {
        version: BOOT_INFO_VERSION,
        regions,
        image_bytes: image.end - image.start,
        stack_bytes: image.stack_top - image.guard - PAGE_SIZE,
    };
    let Ok(mut frames) = nano_kernel::init(&info, bitmap, &mut Serial) else {
        fail("kernel initialization");
    };
    if !frames.reserve(home, (words * 8).div_ceil(4096)) {
        fail("could not reserve the frame map");
    }
    frames
}

fn check_frames(frames: &mut FrameAllocator) {
    let Some(first) = frames.alloc() else {
        fail("no free frames");
    };
    // SAFETY: marco libre, en RAM.
    let kept = unsafe {
        let pointer = first as *mut u64;
        pointer.write_volatile(!first);
        pointer.read_volatile() == !first
    };
    let reused = frames.free(first).is_ok()
        && frames.free(first).is_err()
        && frames.alloc() == Some(first)
        && frames.free(first).is_ok();
    if !kept || !reused {
        fail("the frame allocator is inconsistent");
    }
    println!("NANO mem.frames=ok");
}

fn check_heap() {
    let before = heap::used_bytes();
    {
        let boxed = Box::new(0xA5_u64);
        let mut list = Vec::new();
        list.extend(0..1000_u64);
        let (boxed, list) = (black_box(boxed), black_box(list));
        if heap::used_bytes() < before + 8008 || *boxed != 0xA5 {
            fail("allocations bypass the heap");
        }
        if list.iter().sum::<u64>() != 499_500 {
            fail("the heap does not keep data");
        }
    }
    if heap::used_bytes() != before {
        fail("the heap leaks memory");
    }
    println!("NANO heap=ok");
}

/// Tablas en marcos, accesibles por su dirección física.
struct Physical<'a, 'b> {
    frames: &'a mut FrameAllocator<'b>,
    count: u64,
}

impl Tables for Physical<'_, '_> {
    fn read(&mut self, table: u64, index: usize) -> u64 {
        // SAFETY: tabla reservada por `alloc`, índice menor que 512.
        unsafe { (table as *const u64).add(index).read_volatile() }
    }

    fn write(&mut self, table: u64, index: usize, entry: u64) {
        // SAFETY: igual que `read`.
        unsafe { (table as *mut u64).add(index).write_volatile(entry) }
    }

    fn alloc(&mut self) -> Option<u64> {
        let frame = self.frames.alloc()?;
        // SAFETY: marco recién reservado.
        unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE as usize) };
        self.count += 1;
        Some(frame)
    }
}

/// Identidad: la RAM (con código de solo lectura, datos no ejecutables y la
/// guarda de la pila sin mapear) y los dispositivos que se usan. Devuelve el
/// número de tablas.
fn init_paging(
    frames: &mut FrameAllocator,
    machine: &Machine,
    image: &Image,
    pci: Option<(u64, (u64, u64))>,
) -> (u64, u64) {
    let mut tables = Physical { frames, count: 0 };
    let Some(root) = tables.alloc() else {
        fail("out of memory for the tables");
    };
    let mut map = |address, size, kind| {
        if paging39::map(&mut tables, arch::PAGING, root, address, size, kind).is_err() {
            fail("page tables");
        }
    };
    for &device in arch::DEVICES {
        map(device, PAGE, Kind::Device);
    }
    // El bus 0 del espacio de configuración y las BAR repartidas.
    if let Some((ecam, (start, end))) = pci {
        map(ecam, BLOCK, Kind::Device);
        for block in (start..end).step_by(BLOCK as usize) {
            map(block, BLOCK, Kind::Device);
        }
    }
    let reserved = machine.reserved.as_slice();
    let overlaps = |start, end| reserved.iter().any(|r| r.0 < end && r.1 > start);
    for &(start, end) in machine.ram.as_slice() {
        let mut block = start;
        while block < end {
            let next = block + BLOCK;
            let special = overlaps(block, next) || (image.start < next && image.end > block);
            if !special && next <= end {
                map(block, BLOCK, Kind::Data);
            } else {
                for page in (block..next.min(end)).step_by(PAGE as usize) {
                    if overlaps(page, page + PAGE) || page == image.guard {
                        continue;
                    }
                    let kind = if page >= image.start && page < image.text_end {
                        Kind::Code
                    } else if page >= image.text_end && page < image.rodata_end {
                        Kind::ReadOnly
                    } else {
                        Kind::Data
                    };
                    map(page, PAGE, kind);
                }
            }
            block = next;
        }
    }
    // SAFETY: las tablas mapean en identidad el código, la pila y los
    // dispositivos en uso.
    unsafe { arch::enable_paging(root) };
    (root, tables.count)
}

fn check_timer(frequency: u64) {
    if frequency == 0 {
        fail("unknown timer frequency");
    }
    let start = arch::counter();
    arch::timer_start(frequency / HZ);
    while TICKS.load(Ordering::Relaxed) < 5 {
        if arch::counter() - start > frequency {
            fail("the timer does not interrupt");
        }
        core::hint::spin_loop();
    }
    let ms = (arch::counter() - start) * 1000 / frequency;
    arch::timer_stop();
    println!("NANO timer=ok hz={HZ} five_ticks_ms={ms}");
}

#[cfg(feature = "selftest-overflow")]
#[allow(unconditional_recursion)]
fn overflow(depth: u64) -> u64 {
    let frame = black_box([depth; 64]);
    overflow(depth + 1) + frame[63]
}

/// Cada característica provoca un fallo que el kernel debe informar.
fn selftest() {
    #[cfg(feature = "selftest-panic")]
    panic!("selftest");
    #[cfg(feature = "selftest-null")]
    // SAFETY: debe fallar.
    unsafe {
        arch::load(0);
    }
    #[cfg(feature = "selftest-write-code")]
    // SAFETY: debe fallar.
    unsafe {
        arch::store(image().start);
    }
    #[cfg(feature = "selftest-exec-data")]
    {
        static CODE: Exclusive<u32> = Exclusive(UnsafeCell::new(arch::RETURN));
        // SAFETY: debe fallar; si no, es una instrucción de retorno válida.
        unsafe {
            let call: extern "C" fn() = core::mem::transmute(CODE.0.get());
            black_box(call)();
        }
    }
    #[cfg(feature = "selftest-overflow")]
    black_box(overflow(0));
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("NANO PANIC {info}");
    arch::exit(FAILURE)
}
