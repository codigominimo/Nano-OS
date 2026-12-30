//! `virt` de RISC-V: modo supervisor sobre OpenSBI, UART 16550, temporizador
//! SBI y salida por el dispositivo de pruebas.

use crate::{BREAKPOINT_SEEN, Fault, TICKS, Trap};
use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use nano_driver::irq::Served;
use nano_kernel::paging39::Arch;

pub const NAME: &str = "riscv64";
pub const PAGING: Arch = Arch::Sv39;
pub const MODULE_ARCH: nano_kernel::module::Arch = nano_kernel::module::Arch::Riscv64;
pub const ELF_MACHINE: u16 = nano_kernel::elf::RISCV;
/// Nombre corto y largo del ejecutable de arranque.
pub const BOOT_FILE: (&[u8; 11], Option<&str>) = (b"BOOTRI~1EFI", Some("BOOTRISCV64.EFI"));
pub const DRIVER_PACKAGE: u16 = nano_kernel::package::ARCH_RISCV64_DRIVER;
pub const PROGRAM_PACKAGE: u16 = nano_kernel::package::ARCH_RISCV64;

/// Hace visible a la búsqueda de instrucciones el código y los mapeos nuevos.
pub fn sync_code(_start: u64, _length: u64) {
    // SAFETY: barreras sin otros efectos.
    unsafe { asm!("sfence.vma", "fence.i") };
}
const UART: u64 = 0x1000_0000;
const TEST_DEVICE: u64 = 0x10_0000;
/// Goldfish: nanosegundos desde 1970, la parte baja primero.
const RTC: u64 = 0x10_1000;
pub const DEVICES: &[u64] = &[
    UART,
    TEST_DEVICE,
    RTC,
    PLIC,
    PLIC + 0x2000,
    PLIC_CONTEXT,
    IMSIC,
    APLIC,
    APLIC + 0x1000,
    APLIC + 0x3000,
];

pub use nano_kernel::riscv_iommu::Iommu;
pub const IOMMU_NAME: &str = "riscv";
pub const IOMMU_PAGES: &[u64] = &[0];

/// Antes de avisar a la unidad, que lo escrito en memoria sea visible.
pub fn barrier() {
    // SAFETY: solo ordena accesos.
    unsafe { asm!("fence iorw, iorw") };
}

/// Página donde caen los avisos por mensaje: el fichero del IMSIC.
pub fn message_page() -> Option<u64> {
    AIA.load(Ordering::Relaxed).then_some(IMSIC)
}

/// Con AIA: fichero de interrupciones del hart 0 y APLIC del modo S.
const IMSIC: u64 = 0x2800_0000;
const APLIC: u64 = 0x0D00_0000;
/// Hay AIA y no PLIC.
static AIA: AtomicBool = AtomicBool::new(false);
/// Las identidades de 1 a 31 son para mensajes; las líneas usan su número.
static NEXT_MESSAGE: AtomicU32 = AtomicU32::new(1);

/// Controlador de interrupciones; el contexto 1 es el hart 0 en modo S.
const PLIC: u64 = 0x0C00_0000;
const PLIC_ENABLE: u64 = PLIC + 0x2080;
const PLIC_CONTEXT: u64 = PLIC + 0x20_1000;
/// La primera de las cuatro líneas INTx de PCIe.
pub const PCI_IRQ: u32 = 32;

/// Escribe un registro indirecto del IMSIC (`siselect` y `sireg`), añadiendo
/// los bits de `value`.
fn imsic_set(register: u64, value: u64) {
    // SAFETY: CSR de AIA del modo S, presentes si el árbol anuncia IMSIC.
    unsafe {
        asm!("csrw 0x150, {}", "csrs 0x151, {}", in(reg) register, in(reg) value);
    }
}

/// Elige el controlador de interrupciones según el árbol de dispositivos.
pub fn interrupts_init(aia: bool) {
    AIA.store(aia, Ordering::Relaxed);
    if aia {
        // Entrega activada; el umbral queda a cero: pasan todas.
        imsic_set(0x70, 1);
        // Dominio activado y en modo de mensajes.
        aplic(0, 1 << 8 | 1 << 2);
        // SAFETY: admite las interrupciones externas.
        unsafe { asm!("csrs sie, {}", in(reg) 1_u64 << 9) };
    }
}

fn aplic(at: u64, value: u32) {
    // SAFETY: registro del APLIC, mapeado como dispositivo.
    unsafe { ((APLIC + at) as *mut u32).write_volatile(value) }
}

/// Dónde escribir y qué identidad, para un aviso por mensaje.
pub fn msi() -> Option<(u32, u32)> {
    if !AIA.load(Ordering::Relaxed) {
        return None;
    }
    let id = NEXT_MESSAGE.fetch_add(1, Ordering::Relaxed);
    (id < 32).then_some((IMSIC as u32, id))
}

pub fn msi_enable(id: u32) {
    imsic_set(0xC0, 1 << id);
}
fn plic(at: u64) -> *mut u32 {
    at as *mut u32
}

pub fn irq_enable(line: u32) {
    if AIA.load(Ordering::Relaxed) {
        let at = u64::from(line - 1) * 4;
        // Activa a nivel alto, hacia el hart 0 con su número de identidad.
        aplic(0x0004 + at, 6);
        aplic(0x3004 + at, line);
        msi_enable(line);
        aplic(0x1EDC, line);
        return;
    }
    let bank = PLIC_ENABLE + u64::from(line / 32) * 4;
    // SAFETY: registros del PLIC, mapeados como dispositivo.
    unsafe {
        plic(PLIC + u64::from(line) * 4).write_volatile(1);
        plic(bank).write_volatile(plic(bank).read_volatile() | 1 << (line % 32));
        plic(PLIC_CONTEXT).write_volatile(0);
        asm!("csrs sie, {}", in(reg) 1_u64 << 9);
    }
}

/// Lo que haya en el IMSIC: mensajes y líneas del APLIC.
fn external_aia() {
    loop {
        let top: u64;
        // SAFETY: leer y escribir `stopei` reclama la más prioritaria.
        unsafe { asm!("csrrw {}, 0x15C, zero", out(reg) top) };
        let id = (top >> 16) as u32;
        if id == 0 {
            return;
        }
        let wired = id >= PCI_IRQ;
        match nano_driver::irq::dispatch(id) {
            // Una línea sin dueño se calla.
            Served::Nobody if wired => aplic(0x1FDC, id),
            Served::Nobody => {}
            served => {
                if let Served::First(vendor, device) = served {
                    crate::println!("NANO irq=ok source={id} device={vendor:04x}:{device:04x}");
                }
                // Si la línea sigue alta, que vuelva a avisar.
                if wired {
                    aplic(0x1CDC, id);
                }
            }
        }
    }
}

/// Atiende la línea que anuncie el PLIC.
fn external() {
    if AIA.load(Ordering::Relaxed) {
        return external_aia();
    }
    // SAFETY: leer reclama la interrupción.
    let line = unsafe { plic(PLIC_CONTEXT + 4).read_volatile() };
    if line == 0 {
        return;
    }
    match nano_driver::irq::dispatch(line) {
        // Sin dueño: se le quita la prioridad.
        // SAFETY: como en irq_enable.
        Served::Nobody => unsafe { plic(PLIC + u64::from(line) * 4).write_volatile(0) },
        Served::First(vendor, id) => {
            crate::println!("NANO irq=ok source={line} device={vendor:04x}:{id:04x}")
        }
        Served::Again => {}
    }
    // SAFETY: escribir la línea la da por atendida.
    unsafe { plic(PLIC_CONTEXT + 4).write_volatile(line) };
}

pub fn rtc() -> u64 {
    // SAFETY: registros del reloj de la máquina, ya mapeados.
    let (low, high) = unsafe {
        (
            (RTC as *const u32).read_volatile(),
            ((RTC + 4) as *const u32).read_volatile(),
        )
    };
    (u64::from(high) << 32 | u64::from(low)) / 1_000_000_000
}
/// `ret`.
#[allow(dead_code)]
pub const RETURN: u32 = 0x0000_8067;

// `sscratch` guarda la pila de excepciones: así un desbordamiento de la pila del
// kernel se puede informar.
global_asm!(
    r#"
    .section .text.boot, "ax"
    .global _start
_start:
    la sp, __stack_top
    la t0, __trap_stack_top
    csrw sscratch, t0
    la t0, trap_entry
    csrw stvec, t0
    mv a0, a1
    call kernel_main

    .section .text.trap, "ax"
    .balign 4
trap_entry:
    csrrw sp, sscratch, sp
    addi sp, sp, -128
    sd ra, 0(sp)
    sd t0, 8(sp)
    sd t1, 16(sp)
    sd t2, 24(sp)
    sd t3, 32(sp)
    sd t4, 40(sp)
    sd t5, 48(sp)
    sd t6, 56(sp)
    sd a0, 64(sp)
    sd a1, 72(sp)
    sd a2, 80(sp)
    sd a3, 88(sp)
    sd a4, 96(sp)
    sd a5, 104(sp)
    sd a6, 112(sp)
    sd a7, 120(sp)
    call nano_trap
    ld ra, 0(sp)
    ld t0, 8(sp)
    ld t1, 16(sp)
    ld t2, 24(sp)
    ld t3, 32(sp)
    ld t4, 40(sp)
    ld t5, 48(sp)
    ld t6, 56(sp)
    ld a0, 64(sp)
    ld a1, 72(sp)
    ld a2, 80(sp)
    ld a3, 88(sp)
    ld a4, 96(sp)
    ld a5, 104(sp)
    ld a6, 112(sp)
    ld a7, 120(sp)
    addi sp, sp, 128
    csrrw sp, sscratch, sp
    sret

// run_user(contexto) -> scause.
    .balign 4
    .global run_user
run_user:
    csrci sstatus, 2
    sd ra, 256(a0)
    sd sp, 264(a0)
    sd gp, 272(a0)
    sd tp, 280(a0)
    sd s0, 288(a0)
    sd s1, 296(a0)
    sd s2, 304(a0)
    sd s3, 312(a0)
    sd s4, 320(a0)
    sd s5, 328(a0)
    sd s6, 336(a0)
    sd s7, 344(a0)
    sd s8, 352(a0)
    sd s9, 360(a0)
    sd s10, 368(a0)
    sd s11, 376(a0)
    la t0, user_trap
    csrw stvec, t0
    csrw sscratch, a0
    ld t0, 248(a0)
    csrw sepc, t0
    li t0, 0x100
    csrc sstatus, t0
    li t0, 0x20
    csrs sstatus, t0
    ld x1, 0(a0)
    ld x2, 8(a0)
    ld x3, 16(a0)
    ld x4, 24(a0)
    ld x5, 32(a0)
    ld x6, 40(a0)
    ld x7, 48(a0)
    ld x8, 56(a0)
    ld x9, 64(a0)
    ld x11, 80(a0)
    ld x12, 88(a0)
    ld x13, 96(a0)
    ld x14, 104(a0)
    ld x15, 112(a0)
    ld x16, 120(a0)
    ld x17, 128(a0)
    ld x18, 136(a0)
    ld x19, 144(a0)
    ld x20, 152(a0)
    ld x21, 160(a0)
    ld x22, 168(a0)
    ld x23, 176(a0)
    ld x24, 184(a0)
    ld x25, 192(a0)
    ld x26, 200(a0)
    ld x27, 208(a0)
    ld x28, 216(a0)
    ld x29, 224(a0)
    ld x30, 232(a0)
    ld x31, 240(a0)
    ld a0, 72(a0)
    sret

    .balign 4
user_trap:
    csrrw a0, sscratch, a0
    sd x1, 0(a0)
    sd x2, 8(a0)
    sd x3, 16(a0)
    sd x4, 24(a0)
    sd x5, 32(a0)
    sd x6, 40(a0)
    sd x7, 48(a0)
    sd x8, 56(a0)
    sd x9, 64(a0)
    sd x11, 80(a0)
    sd x12, 88(a0)
    sd x13, 96(a0)
    sd x14, 104(a0)
    sd x15, 112(a0)
    sd x16, 120(a0)
    sd x17, 128(a0)
    sd x18, 136(a0)
    sd x19, 144(a0)
    sd x20, 152(a0)
    sd x21, 160(a0)
    sd x22, 168(a0)
    sd x23, 176(a0)
    sd x24, 184(a0)
    sd x25, 192(a0)
    sd x26, 200(a0)
    sd x27, 208(a0)
    sd x28, 216(a0)
    sd x29, 224(a0)
    sd x30, 232(a0)
    sd x31, 240(a0)
    csrr t0, sscratch
    sd t0, 72(a0)
    csrr t0, sepc
    sd t0, 248(a0)
    // Antes de abrir las interrupciones, que la borran.
    csrr t0, stval
    sd t0, 384(a0)
    la t0, trap_entry
    csrw stvec, t0
    la t0, __trap_stack_top
    csrw sscratch, t0
    ld ra, 256(a0)
    ld sp, 264(a0)
    ld gp, 272(a0)
    ld tp, 280(a0)
    ld s0, 288(a0)
    ld s1, 296(a0)
    ld s2, 304(a0)
    ld s3, 312(a0)
    ld s4, 320(a0)
    ld s5, 328(a0)
    ld s6, 336(a0)
    ld s7, 344(a0)
    ld s8, 352(a0)
    ld s9, 360(a0)
    ld s10, 368(a0)
    ld s11, 376(a0)
    csrr a0, scause
    csrsi sstatus, 2
    ret
    "#
);

unsafe extern "C" {
    fn run_user(context: *mut Context) -> u64;
}

/// Registros de un proceso (`x1`-`x31` y el contador) y, detrás, los que el
/// kernel conserva mientras él corre.
#[repr(C, align(16))]
pub struct Context {
    registers: [u64; 31],
    pc: u64,
    kernel: [u64; 16],
    /// La dirección del último fallo.
    fault: u64,
}

/// Posición en `registers` de `a0`.
const A0: usize = 9;

impl Context {
    pub fn new(entry: u64, stack: u64, argument: u64) -> Self {
        let mut registers = [0; 31];
        registers[1] = stack;
        registers[A0] = argument;
        Self {
            registers,
            pc: entry,
            kernel: [0; 16],
            fault: 0,
        }
    }

    /// Ejecuta el proceso hasta que vuelva al kernel.
    pub fn run(&mut self) -> Trap {
        // SAFETY: el contexto tiene la forma que espera `run_user` y las
        // tablas del proceso están activas.
        let cause = unsafe { run_user(self) };
        if cause == (1 << 63) | 5 {
            tick();
            return Trap::Timer;
        }
        if cause == (1 << 63) | 9 {
            external();
            return Trap::Timer;
        }
        // `ecall` desde modo usuario.
        if cause == 8 {
            self.pc += 4;
            let r = &self.registers;
            return Trap::Call {
                number: r[A0 + 7],
                arguments: [r[A0], r[A0 + 1], r[A0 + 2]],
            };
        }
        Trap::Fault {
            address: self.fault,
            cause,
        }
    }

    pub fn set_result(&mut self, value: u64) {
        self.registers[A0] = value;
    }

    /// Que repita la última llamada.
    pub fn retry(&mut self) {
        self.pc -= 4;
    }
}

/// Cambia el espacio de direcciones.
pub fn set_root(root: u64) {
    // SAFETY: todas las raíces contienen las tablas del kernel.
    unsafe { enable_paging(root) };
}

pub fn reboot() -> ! {
    // SAFETY: el dispositivo de pruebas reinicia la máquina.
    unsafe { (TEST_DEVICE as *mut u32).write_volatile(0x7777) };
    loop {
        // SAFETY: esperar no tiene efectos.
        unsafe { asm!("wfi") };
    }
}

fn tick() {
    TICKS.store(TICKS.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    arm(counter() + INTERVAL.load(Ordering::Relaxed));
}

static INTERVAL: AtomicU64 = AtomicU64::new(0);

fn read8(address: u64) -> u8 {
    // SAFETY: registro de un dispositivo de la máquina.
    unsafe { (address as *const u8).read_volatile() }
}

pub fn init_console() {
    // Cola de entrada con umbral de 14: con menos se pierde lo que llega seguido.
    // SAFETY: registro de control de la cola de la UART.
    unsafe { ((UART + 2) as *mut u8).write_volatile(0xC1) };
}

pub fn get() -> Option<u8> {
    // LSR.DR: hay un byte.
    (read8(UART + 5) & 1 != 0).then(|| read8(UART))
}

pub fn put(byte: u8) {
    while read8(UART + 5) & (1 << 5) == 0 {}
    // SAFETY: registro de transmisión de la UART.
    unsafe { (UART as *mut u8).write_volatile(byte) };
}

pub fn exit(code: u32) -> ! {
    // SAFETY: el dispositivo de pruebas apaga QEMU con ese código.
    unsafe { (TEST_DEVICE as *mut u32).write_volatile((code << 16) | 0x3333) };
    loop {
        // SAFETY: esperar no tiene efectos.
        unsafe { asm!("wfi") };
    }
}

/// OpenSBI entrega el árbol en `a1`.
pub fn device_tree(argument: u64) -> u64 {
    argument
}

pub fn breakpoint() {
    // SAFETY: el manejador salta la instrucción.
    unsafe { asm!("ebreak") };
}

/// # Safety
/// Las tablas deben mapear en identidad todo lo que se esté usando.
pub unsafe fn enable_paging(root: u64) {
    // Modo Sv39.
    let satp = (8_u64 << 60) | (root >> 12);
    // SAFETY: responsabilidad del llamante.
    unsafe { asm!("sfence.vma", "csrw satp, {}", "sfence.vma", in(reg) satp) };
}

pub fn idle() {
    // SAFETY: esperar una interrupción no tiene otros efectos.
    unsafe { asm!("wfi") };
}

pub fn counter() -> u64 {
    let value;
    // SAFETY: lectura del contador.
    unsafe { asm!("csrr {}, time", out(reg) value) };
    value
}

pub fn timer_frequency(from_tree: u64) -> u64 {
    from_tree
}

/// `set_timer` de la extensión TIME de SBI.
fn arm(at: u64) {
    // SAFETY: llamada al firmware; solo modifica `a0` y `a1`.
    unsafe {
        asm!(
            "ecall",
            inlateout("a0") at => _,
            lateout("a1") _,
            in("a6") 0_u64,
            in("a7") 0x5449_4D45_u64,
        );
    }
}

/// Se puede esperar a una interrupción: el temporizador acabará despertando.
static TICKING: AtomicU64 = AtomicU64::new(0);

/// El `wait` de los controladores. Con las interrupciones enmascaradas, como
/// dentro del kernel, `wfi` despierta igual y se atiende aquí.
pub extern "C" fn wait() {
    if TICKING.load(Ordering::Relaxed) == 0 {
        return;
    }
    idle();
    let pending: u64;
    // SAFETY: lectura de las interrupciones pendientes.
    unsafe { asm!("csrr {}, sip", out(reg) pending) };
    if pending & 1 << 9 != 0 {
        external();
    }
    if pending & 1 << 5 != 0 {
        tick();
    }
}

pub fn timer_start(interval: u64) {
    TICKING.store(1, Ordering::Relaxed);
    INTERVAL.store(interval, Ordering::Relaxed);
    arm(counter() + interval);
    // SAFETY: el vector está cargado; activa la interrupción del temporizador.
    unsafe {
        asm!("csrs sie, {}", in(reg) 1_u64 << 5);
        asm!("csrs sstatus, {}", in(reg) 1_u64 << 1);
    }
}

pub fn timer_stop() {
    TICKING.store(0, Ordering::Relaxed);
    // SAFETY: enmascara las interrupciones.
    unsafe { asm!("csrc sstatus, {}", in(reg) 1_u64 << 1) };
}

/// # Safety
/// Solo para provocar un fallo.
#[allow(dead_code)]
pub unsafe fn load(address: u64) {
    // SAFETY: responsabilidad del llamante.
    unsafe { asm!("ld {0}, 0({1})", out(reg) _, in(reg) address) };
}

/// # Safety
/// Solo para provocar un fallo.
#[allow(dead_code)]
pub unsafe fn store(address: u64) {
    // SAFETY: responsabilidad del llamante.
    unsafe { asm!("sd zero, 0({})", in(reg) address) };
}

#[unsafe(no_mangle)]
extern "C" fn nano_trap() {
    let (cause, address, pc): (u64, u64, u64);
    // SAFETY: registros de la excepción en curso.
    unsafe {
        asm!("csrr {}, scause", out(reg) cause);
        asm!("csrr {}, stval", out(reg) address);
        asm!("csrr {}, sepc", out(reg) pc);
    }
    if cause == (1 << 63) | 5 {
        return tick();
    }
    if cause == (1 << 63) | 9 {
        return external();
    }
    if cause == 3 {
        BREAKPOINT_SEEN.store(true, Ordering::Relaxed);
        // SAFETY: `pc` apunta al `ebreak`, de 2 o 4 bytes.
        let low = unsafe { (pc as *const u16).read_volatile() };
        let next = pc + if low & 3 == 3 { 4 } else { 2 };
        // SAFETY: vuelve a la instrucción siguiente.
        unsafe { asm!("csrw sepc, {}", in(reg) next) };
        return;
    }
    let what = match cause {
        5 | 13 => Fault::Read,
        7 | 15 => Fault::Write,
        1 | 12 => Fault::Execute,
        _ => Fault::Other,
    };
    crate::fault(what, address, cause)
}
