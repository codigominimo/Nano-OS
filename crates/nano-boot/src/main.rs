//! Arranque UEFI x86-64. Obtiene el mapa de memoria, abandona los servicios
//! del firmware, toma el control de la memoria y arranca el temporizador.
#![no_std]
#![no_main]

extern crate alloc;

mod console;
mod cpu;
mod hardware;
mod heap;
mod i2c;
mod installer;
mod intrinsics;
mod iommu;
mod irq;
mod loader;
mod modules;
mod nvram;
mod packages;
mod paging;
mod power;
mod process;
mod ps2;
mod selftest;
mod serial;
mod spi;
mod timer;
mod uefi;
mod usb_old;
mod vmmouse;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::hint::black_box;
use nano_abi::{style, tr};
use nano_kernel::memory::{FrameAllocator, MemoryRegion, RegionKind};
use nano_kernel::{BOOT_INFO_VERSION, BootInfo, initrd, net, netcfg};
use serial::Serial;

const STACK_BYTES: usize = 64 * 1024;
const MAP_BYTES: usize = 32 * 1024;
const MAX_REGIONS: usize = 512;

/// Almacenamiento estático de acceso exclusivo: solo hay una CPU activa y el
/// kernel no es interrumpible mientras los usa.
#[repr(C, align(16))]
struct Exclusive<T>(UnsafeCell<T>);
unsafe impl<T> Sync for Exclusive<T> {}

/// Pila con una página de guarda debajo, que las tablas dejan sin mapear.
#[repr(C, align(4096))]
struct GuardedStack<const N: usize> {
    guard: UnsafeCell<[u8; 4096]>,
    stack: UnsafeCell<[u8; N]>,
}
// SAFETY: solo la usa la CPU como pila.
unsafe impl<const N: usize> Sync for GuardedStack<N> {}

impl<const N: usize> GuardedStack<N> {
    const fn new() -> Self {
        Self {
            guard: UnsafeCell::new([0; 4096]),
            stack: UnsafeCell::new([0; N]),
        }
    }

    fn top(&self) -> *mut u8 {
        self.stack.get().cast::<u8>().wrapping_add(N)
    }

    fn guard_address(&self) -> u64 {
        self.guard.get() as u64
    }

    fn guards(&self, address: u64) -> bool {
        address.wrapping_sub(self.guard_address()) < 4096
    }
}

static STACK: GuardedStack<STACK_BYTES> = GuardedStack::new();
static MAP: Exclusive<[u8; MAP_BYTES]> = Exclusive(UnsafeCell::new([0; MAP_BYTES]));
static REGIONS: Exclusive<[MemoryRegion; MAX_REGIONS]> = Exclusive(UnsafeCell::new(
    [MemoryRegion::new(0, 0, RegionKind::Reserved); MAX_REGIONS],
));
static HANDOFF: Exclusive<Handoff> = Exclusive(UnsafeCell::new(Handoff {
    regions: 0,
    image: paging::Image { base: 0, size: 0 },
    start_tsc: 0,
    tsc_khz: 0,
    rsdp: 0,
    runtime: 0,
    runtime_code: [(0, 0); nvram::RANGES],
    initrd: None,
    packages: None,
    installer: None,
    live_efi: None,
    selection: &[],
    removal: None,
    display: None,
    console: false,
    model: None,
    catalog: None,
    setup: None,
    drivers: None,
    loader: None,
}));

#[derive(Clone, Copy)]
struct Handoff {
    regions: usize,
    image: paging::Image,
    start_tsc: u64,
    tsc_khz: u64,
    /// 0 si el firmware no publica ACPI.
    rsdp: u64,
    /// La tabla de servicios de ejecución y dónde está su código.
    runtime: u64,
    runtime_code: [(u64, u64); nvram::RANGES],
    initrd: Option<&'static [u8]>,
    packages: Option<&'static [u8]>,
    /// El propio ejecutable, solo si el medio pide instalar.
    installer: Option<&'static [u8]>,
    /// El cargador EFI de la sesión live, para instalarlo.
    live_efi: Option<&'static [u8]>,
    /// Macromódulos que instalar.
    selection: &'static [u8],
    /// Macromódulo que quitar del disco.
    removal: Option<&'static [u8]>,
    display: Option<uefi::Display>,
    /// El sistema instalado acaba en la consola.
    console: bool,
    model: Option<&'static [u8]>,
    catalog: Option<&'static [u8]>,
    /// Repositorio; presente en el medio que abre el instalador.
    setup: Option<&'static [u8]>,
    /// Controladores del disco instalado o del medio.
    drivers: Option<&'static [u8]>,
    loader: Option<&'static [u8]>,
}

/// Punto de entrada que invoca el firmware.
///
/// # Safety
/// `image` y `system_table` deben ser los que entrega UEFI.
#[unsafe(no_mangle)]
pub unsafe extern "efiapi" fn efi_main(
    image: uefi::Handle,
    system_table: *const uefi::SystemTable,
) -> usize {
    let start_tsc = cpu::rdtsc();
    serial::init();
    let _ = writeln!(Serial, "\nNANO boot version={}", env!("CARGO_PKG_VERSION"));

    // SAFETY: punteros entregados por el firmware; MAP y REGIONS son exclusivos.
    unsafe {
        let services = (*system_table).boot_services;

        let before = cpu::rdtsc();
        ((*services).stall)(10_000);
        let tsc_khz = (cpu::rdtsc() - before) / 10;

        let Some((base, size)) = uefi::loaded_image(services, image) else {
            fail("could not query the loaded image");
        };

        let rsdp = uefi::rsdp(system_table).unwrap_or(0);

        let file = |name| uefi::read_file(services, image, name);
        let initrd = file("\\EFI\\NANO\\INITRD");
        let packages = file("\\EFI\\NANO\\PACKAGES");
        let selection = file("\\EFI\\NANO\\INSTALL");
        let setup = file("\\EFI\\NANO\\SETUP");
        let installer = selection
            .or(setup)
            .and_then(|_| file("\\EFI\\BOOT\\BOOTX64.EFI"));
        let catalog = file("\\EFI\\NANO\\CATALOG");
        if uefi::is_trial(services, image) {
            cpu::TRIAL.store(true, core::sync::atomic::Ordering::Relaxed);
        }
        let drivers = file("\\EFI\\NANO\\DRIVERS");
        let loader = file("\\EFI\\NANO\\LOADER");
        let removal = file("\\EFI\\NANO\\REMOVE");
        let display = uefi::display(services);
        let model = file("\\EFI\\NANO\\MODEL");
        let console = file("\\EFI\\NANO\\SESSION").is_some();
        // Lo que `setup-nano` copiará al disco: este mismo arranque.
        let live_efi = file("\\EFI\\NANO\\LIVE").and_then(|_| {
            cpu::LIVE.store(true, core::sync::atomic::Ordering::Relaxed);
            file("\\EFI\\BOOT\\BOOTX64.EFI")
        });

        let map = &mut *MAP.0.get();
        let map = match uefi::exit_boot_services(services, image, map) {
            Ok(map) => map,
            Err(status) => {
                let _ = writeln!(Serial, "NANO uefi.status={status:#x}");
                fail("ExitBootServices failed");
            }
        };
        // A partir de aquí no existe ningún servicio de arranque.
        asm!("cli", options(nomem, nostack));

        let regions = &mut *REGIONS.0.get();
        let Some(count) = uefi::convert_map(&map, regions) else {
            fail("memory map too large");
        };
        let mut runtime_code = [(0, 0); nvram::RANGES];
        // Si no se puede mapear su código, no se llama al firmware.
        let runtime = match uefi::runtime_code(&map, &mut runtime_code) {
            true => uefi::runtime_services(system_table),
            false => 0,
        };

        *HANDOFF.0.get() = Handoff {
            regions: count,
            image: paging::Image { base, size },
            start_tsc,
            tsc_khz,
            rsdp,
            runtime,
            runtime_code,
            initrd,
            packages,
            installer,
            live_efi,
            selection: selection.unwrap_or_default(),
            removal,
            display,
            model,
            console,
            catalog,
            setup,
            drivers,
            loader,
        };

        // Pila propia: la del firmware vive en memoria recuperable.
        asm!(
            "mov rsp, {top}",
            "sub rsp, 32",
            "call {entry}",
            top = in(reg) STACK.top(),
            entry = sym run,
            options(noreturn),
        );
    }
}

extern "efiapi" fn run() -> ! {
    // SAFETY: efi_main terminó de escribir antes de saltar aquí.
    let (handoff, regions) = unsafe {
        let handoff = *HANDOFF.0.get();
        let regions: &'static [MemoryRegion] = &(&*REGIONS.0.get())[..handoff.regions];
        (handoff, regions)
    };

    if let Some(screen) = handoff.display {
        // SAFETY: las tablas del firmware, aún activas, mapean la pantalla.
        unsafe { console::mirror(screen) };
    }
    // SAFETY: se ejecuta una sola vez, sin interrupciones externas activas.
    unsafe { cpu::init_tables() };
    cpu::breakpoint();
    let _ = writeln!(Serial, "NANO cpu.exceptions=ok");

    packages::set_model(handoff.model);
    let (mut frames, mut paging) = init_memory(&handoff, regions);
    // Las tablas propias no traen la pantalla: se mapea antes de volver a usarla.
    let mut screen = handoff.display.filter(|d| {
        let bytes = u64::from(d.stride) * u64::from(d.height) * 4;
        paging.map_mmio(&mut frames, regions, d.base, bytes).is_ok()
    });
    if let Some(screen) = screen {
        // SAFETY: recién mapeada.
        unsafe { console::mirror(screen) };
    }
    check_frames(&mut frames);
    check_heap();
    let _ = writeln!(Serial, "{}{LOGO}{}", style::BLUE, style::RESET);
    let _ = writeln!(Serial, "Nano Operating System\n");
    ok(tr!("Kernel initialized", "Kernel iniciado"));
    ok(tr!(
        "Memory manager initialized",
        "Gestor de memoria iniciado"
    ));
    let mut devices = hardware::report(handoff.rsdp, regions);
    power::report_time();
    iommu::start(&mut frames, |frames, base| {
        paging.map_mmio(frames, regions, base, 0x2000).is_ok()
    });
    let (mut disks, mut nics) = (Vec::new(), Vec::new());
    let mut platform = modules::Platform {
        disks: &mut disks,
        nics: &mut nics,
        frames: &mut frames,
        paging: &mut paging,
        regions,
        tsc_khz: handoff.tsc_khz,
        grant: None,
    };
    let summary = modules::start(&mut platform, &devices);
    // La pantalla de un controlador sustituye a la que dejó el firmware.
    if let Some(found) = modules::virtio_gpu::display() {
        screen = Some(found);
        // SAFETY: es RAM, que ya está mapeada.
        unsafe { console::mirror(found) };
    }
    // Los discos USB se ofrecen a los controladores como un dispositivo más.
    for handle in 0..modules::usb_input::storage().min(8) {
        devices.push(loader::usb_storage(handle as u8));
    }
    devices.extend(loader::acpi_storage().map(|(_, device)| device));
    let vmd: Vec<_> = devices
        .iter()
        .filter(|d| nano_kernel::vmd::is_controller(d.vendor, d.id))
        .copied()
        .collect();
    for controller in vmd {
        let write = |ports: &mut hardware::Ports, offset, value| {
            let (bus, device, function) = (controller.bus, controller.device, controller.function);
            ports.write(bus, device, function, offset, value);
        };
        // La primera ventana es la de configuración.
        let found = nano_kernel::pci::windows(&mut hardware::Ports, write, controller);
        if let Some(&(base, size)) = found.first()
            && platform.map_mmio(base, size).is_ok()
        {
            nano_kernel::device::claimed(controller, "vmd");
            // Los discos escriben en memoria a través de él.
            let (bus, device, function) = (controller.bus, controller.device, controller.function);
            let command =
                nano_kernel::pci::ConfigSpace::read(&mut hardware::Ports, bus, device, function, 4);
            hardware::Ports.write(bus, device, function, 4, command & 0xFFFF | 6);
            let disks = loader::behind_vmd(controller, base, size);
            let _ = writeln!(Serial, "NANO vmd={base:#x} disks={}", disks.len());
            devices.extend(disks);
        }
    }
    let mut loader = loader::Loader::new();
    loader.claimed = summary.claimed.clone();
    if let Some(bundle) = handoff.drivers {
        loader.load_bundle(&mut platform, bundle, &devices);
    }
    summary.report(&devices, &loader.claimed);
    // Con esto en `dmesg` se sabe por qué una ranura no da disco.
    for (base, _) in loader::acpi_storage() {
        let base = u64::from(base);
        if platform.map_mmio(base, 0x1000).is_ok() {
            let read = |at: u64| {
                // SAFETY: registro de la ranura, recién mapeada.
                unsafe { core::ptr::read_volatile((base + at) as *const u32) }
            };
            let _ = writeln!(
                Serial,
                "NANO sdhci.slot={base:#x} version={:#06x} caps={:#010x} present={:#010x}",
                read(0xFC) >> 16,
                read(0x40),
                read(0x24)
            );
        }
    }
    i2c::start(&mut platform, &devices);
    usb_old::start(&mut platform, &devices);
    spi::start(&mut platform, &devices);
    match platform.disks.len() {
        0 => {
            let text = tr!("No disk detected", "No se ha detectado ning\u{fa}n disco");
            let _ = writeln!(Serial, "{} {text}", style::WARN);
        }
        count => {
            let text = tr!(
                "Storage detected, disks:",
                "Almacenamiento detectado, discos:"
            );
            let _ = writeln!(Serial, "{} {text} {count}", style::OK);
        }
    }
    ok(tr!(
        "Hardware detection completed",
        "Detecci\u{f3}n de hardware terminada"
    ));

    timer::init();
    // Se anota en pantalla: en un portátil dice qué teclado esperar.
    let ps2 = if ps2::init_keyboard() { "ok" } else { "none" };
    let _ = writeln!(Serial, "NANO input.ps2={ps2}");
    // SAFETY: IDT cargada y temporizador programado. Límite: un segundo.
    if unsafe { timer::wait_ticks(1, handoff.tsc_khz * 1000) }.is_none() {
        fail("the timer does not interrupt");
    }
    let _ = writeln!(Serial, "NANO timer=ok hz={}", timer::HZ);
    power::start();
    ok(tr!(
        "Core services initialized",
        "Servicios b\u{e1}sicos iniciados"
    ));

    // Con varias tarjetas, la primera que consigue dirección.
    let (mut nic, mut network) = (None, None);
    while let Some(mut card) = nics.pop() {
        network = configure(card.as_mut(), handoff.tsc_khz);
        nic = Some(card);
        if network.is_some() {
            break;
        }
    }
    #[cfg(feature = "selftest-early-panic")]
    panic!("selftest");
    #[allow(unreachable_code)]
    if cpu::TRIAL.load(core::sync::atomic::Ordering::Relaxed) {
        packages::confirm_update(&mut disks);
    }
    // El medio de instalación abre el instalador y nada más.
    if let (Some(repository), Some(efi)) = (handoff.setup, handoff.installer) {
        installer::Installer {
            // SAFETY: la pantalla acaba de mapearse.
            console: unsafe { console::Console::new(screen) },
            frames: Some(&mut frames),
            paging: &mut paging,
            regions,
            loader,
            drivers: Vec::new(),
            medium_drivers: handoff.drivers,
            disks: &mut disks,
            nic,
            network,
            devices: &devices,
            efi,
            boot: handoff.loader,
            bundle: handoff.packages,
            catalog: handoff.catalog,
            repository,
            tsc_khz: handoff.tsc_khz,
            connections: 0,
        }
        .run();
    }

    // Para las secuencias de TCP.
    installer::seed_from_cpu();
    // Sin dirección no hay servicio de red.
    let service = nic.zip(network).map(|(nic, network)| {
        let khz = handoff.tsc_khz.max(1);
        let clock = Box::new(move || cpu::rdtsc() / khz);
        Box::leak(Box::new(net::Service::new(nic, network, clock)))
    });
    // Un medio de instalación o mantenimiento no ejecuta programas.
    if let Some(efi) = handoff.installer {
        let bundle = handoff.packages;
        let catalog = handoff.catalog;
        packages::install(
            &mut frames,
            &mut disks,
            (efi, handoff.loader),
            bundle,
            catalog,
            handoff.drivers,
            handoff.selection,
        );
    } else if let Some(name) = handoff.removal {
        packages::remove(&mut frames, &mut disks, name);
    } else {
        let programs = programs(&handoff);
        if !programs.is_empty() || handoff.console {
            // La pantalla pasa a los programas; con consola, sigue copiando
            // hasta que uno la pida.
            if handoff.console {
                let text = tr!("Nano OS is ready.", "Nano OS est\u{e1} listo.");
                let _ = writeln!(Serial, "\n{text}\n");
            } else {
                console::unmirror();
            }
            // SAFETY: tablas propias activas, temporizador listo e IDT cargada.
            let setup = unsafe {
                process::run(
                    &mut frames,
                    &paging,
                    &programs,
                    service,
                    screen,
                    handoff.model,
                    handoff.console,
                    disks,
                )
            };
            if let (Some(mut disks), Some(efi)) = (setup, handoff.live_efi) {
                installer::Installer {
                    // SAFETY: la pantalla sigue mapeada y los programas acabaron.
                    console: unsafe { console::Console::new(screen) },
                    frames: Some(&mut frames),
                    paging: &mut paging,
                    regions,
                    loader,
                    drivers: Vec::new(),
                    medium_drivers: handoff.drivers,
                    disks: &mut disks,
                    // Sin red: todo lo trae el medio.
                    nic: None,
                    network: None,
                    devices: &devices,
                    efi,
                    boot: handoff.loader,
                    bundle: handoff.packages,
                    catalog: handoff.catalog,
                    repository: b"",
                    tsc_khz: handoff.tsc_khz,
                    connections: 0,
                }
                .run();
            }
        }
    }
    selftest::run(&mut frames, handoff.tsc_khz);

    let _ = writeln!(Serial, "NANO mem.free_kib={}", frames.free_bytes() / 1024);
    let elapsed_us = (cpu::rdtsc() - handoff.start_tsc) * 1000 / handoff.tsc_khz.max(1);
    let _ = writeln!(Serial, "NANO boot.kernel_us={elapsed_us}");
    let _ = writeln!(Serial, "NANO READY");
    cpu::exit(cpu::ExitCode::Success)
}

/// «Nano OS» en grande, al empezar el arranque.
const LOGO: &str = r"
 _   _                      ___  ____
| \ | | __ _ _ __   ___    / _ \/ ___|
|  \| |/ _` | '_ \ / _ \  | | | \___ \
| |\  | (_| | | | | (_) | | |_| |___) |
|_| \_|\__,_|_| |_|\___/   \___/|____/
";

/// Un paso del arranque que ha terminado bien.
fn ok(text: &str) {
    let _ = writeln!(Serial, "{} {text}", style::OK);
}

/// Pide la configuración de red por DHCP.
fn configure(nic: &mut dyn net::Nic, tsc_khz: u64) -> Option<netcfg::Config> {
    let khz = tsc_khz.max(1);
    let mut clock = || cpu::rdtsc() / khz;
    match netcfg::dhcp(nic, cpu::rdtsc() as u32, &mut clock) {
        Ok(config) => {
            let [a, b, c, d] = config.ip;
            let _ = writeln!(Serial, "NANO net.ip={a}.{b}.{c}.{d} source=dhcp");
            Some(config)
        }
        Err(error) => {
            let _ = writeln!(Serial, "NANO net.dhcp=failed {error:?}");
            None
        }
    }
}

/// Programas del initrd seguidos de los de los paquetes con firma válida.
fn programs(handoff: &Handoff) -> Vec<(&'static str, &'static [u8])> {
    let mut programs = Vec::new();
    match handoff.initrd.map(initrd::parse) {
        Some(Some(files)) => programs.extend(files.map(|f| (f.name, f.data))),
        Some(None) => {
            let _ = writeln!(Serial, "NANO initrd=invalid");
        }
        None => {
            let _ = writeln!(Serial, "NANO initrd=absent");
        }
    }
    if let Some(bundle) = handoff.packages {
        let (accepted, _) = packages::verify(bundle);
        let programs_only = accepted.iter().filter(|p| !p.driver);
        programs.extend(programs_only.map(|p| (p.name, p.data)));
    }
    programs
}

/// Asignador de marcos, tablas propias, recuperación de la memoria del firmware
/// y heap, en ese orden.
fn init_memory(
    handoff: &Handoff,
    regions: &'static [MemoryRegion],
) -> (FrameAllocator<'static>, paging::Paging) {
    let words = FrameAllocator::bitmap_words(regions);
    let Some(home) = FrameAllocator::bitmap_home(regions) else {
        fail("out of memory for the frame map");
    };
    // SAFETY: memoria libre, alineada y mapeada en identidad; se aparta abajo.
    let bitmap = unsafe { core::slice::from_raw_parts_mut(home as *mut u64, words) };

    let info = BootInfo {
        version: BOOT_INFO_VERSION,
        regions,
        image_bytes: handoff.image.size,
        stack_bytes: STACK_BYTES as u64,
    };
    let mut frames = match nano_kernel::init(&info, bitmap, &mut Serial) {
        Ok(frames) => frames,
        Err(error) => {
            let _ = writeln!(Serial, "NANO kernel.error={error:?}");
            fail("kernel initialization");
        }
    };
    let bitmap_pages = (words * 8).div_ceil(4096);
    if !frames.reserve(home, bitmap_pages) {
        fail("could not reserve the frame map");
    }

    let [fault, trap] = cpu::stack_guards();
    let mut guards = [STACK.guard_address(), fault, trap];
    guards.sort_unstable();
    // SAFETY: mapa del firmware, esta imagen y guardas que nadie usa.
    let paging = match unsafe {
        paging::activate(
            &mut frames,
            regions,
            handoff.image,
            &guards,
            &handoff.runtime_code,
        )
    } {
        Ok(paging) => {
            console::unmirror();
            paging
        }
        Err(error) => {
            let _ = writeln!(Serial, "NANO paging.error={error:?}");
            fail("page tables");
        }
    };
    let _ = writeln!(Serial, "NANO paging=ok");
    // SAFETY: aún no hay procesos y las tablas ya mapean su código.
    unsafe { nvram::keep(handoff.runtime) };
    // Leer no cambia nada y dice ya si el firmware admite la llamada.
    if let Some(mut anchor) = nvram::anchor() {
        let found = nano_kernel::audit::Anchor::load(&mut anchor).is_some();
        let _ = writeln!(Serial, "NANO firmware.variables=ok anchor={found}");
    }

    // Ya no se usa ni la pila ni las tablas del firmware.
    let reclaimed = frames.reclaim_boot_memory();
    // SAFETY: una sola vez, con las tablas propias activas.
    if !unsafe { heap::init(&mut frames) } {
        fail("out of memory for the heap");
    }
    let _ = writeln!(Serial, "NANO mem.reclaimed_kib={}", reclaimed / 1024);
    let _ = writeln!(Serial, "NANO mem.page_tables_kib={}", paging.bytes / 1024);
    let _ = writeln!(Serial, "NANO mem.frame_bitmap_kib={}", bitmap_pages * 4);
    let _ = writeln!(Serial, "NANO mem.heap_kib={}", heap::bytes() / 1024);
    (frames, paging)
}

/// Un marco conserva lo escrito y, una vez liberado, vuelve a entregarse.
fn check_frames(frames: &mut FrameAllocator) {
    let Some(first) = frames.alloc() else {
        fail("no free frames");
    };
    // SAFETY: marco libre y mapeado.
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
    let _ = writeln!(Serial, "NANO mem.frames=ok");
}

fn check_heap() {
    let before = heap::used_bytes();
    {
        let boxed = Box::new(0xA5_u64);
        let mut list = Vec::new();
        list.extend(0..1000_u64);
        // `black_box` impide que el compilador elimine las reservas.
        let (boxed, list) = (black_box(boxed), black_box(list));
        if heap::used_bytes() < before + 8008 {
            fail("allocations bypass the heap");
        }
        if *boxed != 0xA5 || list.iter().sum::<u64>() != 499_500 {
            fail("the heap does not keep data");
        }
    }
    if heap::used_bytes() != before {
        fail("the heap leaks memory");
    }
    let _ = writeln!(Serial, "NANO heap=ok");
}

fn fail(reason: &str) -> ! {
    let _ = writeln!(Serial, "NANO FAIL {reason}");
    cpu::exit(cpu::ExitCode::Failure)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Serial, "NANO PANIC {info}");
    cpu::exit(cpu::ExitCode::Failure)
}
