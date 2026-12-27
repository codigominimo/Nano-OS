//! `virt` de RISC-V: modo supervisor sobre OpenSBI, UART 16550, temporizador
//! SBI y salida por el dispositivo de pruebas.

use crate::{BREAKPOINT_SEEN, Fault, TICKS};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering};
use nano_kernel::paging39::Arch;

pub const NAME: &str = "riscv64";
pub const PAGING: Arch = Arch::Sv39;
pub const MODULE_ARCH: nano_kernel::module::Arch = nano_kernel::module::Arch::Riscv64;
pub const ELF_MACHINE: u16 = nano_kernel::elf::RISCV;
/// Nombre corto y largo del ejecutable de arranque.
pub const BOOT_FILE: (&[u8; 11], Option<&str>) = (b"BOOTRI~1EFI", Some("BOOTRISCV64.EFI"));
pub const DRIVER_PACKAGE: u16 = nano_kernel::package::ARCH_RISCV64_DRIVER;

/// Hace visible a la búsqueda de instrucciones el código y los mapeos nuevos.
pub fn sync_code(_start: u64, _length: u64) {
    // SAFETY: barreras sin otros efectos.
    unsafe { asm!("sfence.vma", "fence.i") };
}
const UART: u64 = 0x1000_0000;
const TEST_DEVICE: u64 = 0x10_0000;
pub const DEVICES: &[u64] = &[UART, TEST_DEVICE];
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
    "#
);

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

pub fn timer_start(interval: u64) {
    INTERVAL.store(interval, Ordering::Relaxed);
    arm(counter() + interval);
    // SAFETY: el vector está cargado; activa la interrupción del temporizador.
    unsafe {
        asm!("csrs sie, {}", in(reg) 1_u64 << 5);
        asm!("csrs sstatus, {}", in(reg) 1_u64 << 1);
    }
}

pub fn timer_stop() {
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
        TICKS.store(TICKS.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
        arm(counter() + INTERVAL.load(Ordering::Relaxed));
        return;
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
