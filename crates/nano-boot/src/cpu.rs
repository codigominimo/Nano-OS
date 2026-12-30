//! Específico de x86-64: puertos, TSC, GDT, TSS, IDT y salida.

use crate::serial::Serial;
use crate::{Exclusive, GuardedStack, process, timer};
use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::fmt::Write;

pub fn outb(port: u16, value: u8) {
    // SAFETY: E/S de puertos en anillo 0; los llamadores usan puertos conocidos.
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) };
}

pub fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: igual que `outb`.
    unsafe { asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack)) };
    value
}

pub fn outw(port: u16, value: u16) {
    // SAFETY: igual que `outb`.
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack)) };
}

pub fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: igual que `outb`.
    unsafe { asm!("in ax, dx", out("ax") value, in("dx") port, options(nomem, nostack)) };
    value
}

pub fn outl(port: u16, value: u32) {
    // SAFETY: igual que `outb`.
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack)) };
}

pub fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: igual que `outb`.
    unsafe { asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack)) };
    value
}

pub fn rdtsc() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: instrucción sin efectos sobre memoria.
    unsafe { asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack)) };
    (u64::from(high) << 32) | u64::from(low)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Success = 0x10,
    Failure = 0x11,
}

/// Con `isa-debug-exit` QEMU termina; sin él, la CPU queda detenida.
/// Este sistema está a prueba: si falla, se reinicia para volver al anterior.
/// Sesión live, sin instalar.
pub static LIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub static TRIAL: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Reinicia por el controlador 8042 y, si no, por el puerto 0xCF9.
pub fn reboot() -> ! {
    crate::power::watch(false);
    crate::power::reset();
    outb(0x64, 0xFE);
    // Margen para que el primero actúe.
    for _ in 0..1_000_000 {
        core::hint::spin_loop();
    }
    outb(0xCF9, 0x06);
    loop {
        core::hint::spin_loop();
    }
}

pub fn exit(code: ExitCode) -> ! {
    if code == ExitCode::Failure && TRIAL.load(core::sync::atomic::Ordering::Relaxed) {
        // Unos segundos para leer el fallo en pantalla.
        let end = rdtsc() + 10_000_000_000;
        while rdtsc() < end {
            core::hint::spin_loop();
        }
        reboot();
    }
    outb(0xF4, code as u8);
    // Sin ese dispositivo se sigue aquí: que el botón pueda apagar.
    if code == ExitCode::Success && crate::power::ready() {
        crate::power::halt();
    }
    loop {
        // SAFETY: detener la CPU no afecta a la memoria.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

pub fn breakpoint() {
    // SAFETY: la IDT ya está cargada y el vector 3 retorna.
    unsafe { asm!("int3") };
}

#[cfg(feature = "selftest-fault")]
pub fn invalid_opcode() {
    // SAFETY: provoca #UD a propósito; el manejador no retorna.
    unsafe { asm!("ud2") };
}

/// 32 excepciones, 16 líneas del PIC, llamadas al sistema y arranque de
/// procesos.
const VECTORS: usize = 58;
pub const SYSCALL: u64 = 48;
pub const ENTER: u64 = 49;

// 50 entradas de 16 bytes cada una. El tramo común guarda todo el estado en la
// pila, con la forma de [`Frame`]: cambiar de proceso es sustituir ese bloque.
global_asm!(
    r#"
    .p2align 4
    .globl nano_isr_table
nano_isr_table:
    .set vector, 0
    .rept 58
    .p2align 4
    .if (vector == 8) || (vector >= 10 && vector <= 14) || (vector == 17) || (vector == 21) || (vector == 29) || (vector == 30)
    .else
    pushq $0
    .endif
    pushq $vector
    jmp nano_isr_common
    .set vector, vector + 1
    .endr

nano_isr_common:
    pushq %rax
    pushq %rbx
    pushq %rcx
    pushq %rdx
    pushq %rsi
    pushq %rdi
    pushq %rbp
    pushq %r8
    pushq %r9
    pushq %r10
    pushq %r11
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    cld
    subq $512, %rsp
    fxsave64 (%rsp)
    movq %rsp, %rcx
    subq $32, %rsp
    call nano_interrupt
    addq $32, %rsp
    fxrstor64 (%rsp)
    addq $512, %rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %r11
    popq %r10
    popq %r9
    popq %r8
    popq %rbp
    popq %rdi
    popq %rsi
    popq %rdx
    popq %rcx
    popq %rbx
    popq %rax
    addq $16, %rsp
    iretq
    "#,
    options(att_syntax)
);

unsafe extern "C" {
    static nano_isr_table: u8;
}

/// Estado completo del código interrumpido, tal como queda en la pila.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Frame {
    /// Área de `fxsave`: registros x87 y SSE.
    pub fpu: [u8; 512],
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl Frame {
    /// Estado inicial de un proceso: interrupciones activas, sin privilegios.
    pub fn user(entry: u64, stack: u64, argument: u64) -> Self {
        // SAFETY: todo ceros es un valor válido para enteros y bytes.
        let mut frame: Frame = unsafe { core::mem::zeroed() };
        // Palabra de control x87 y MXCSR por defecto.
        frame.fpu[0..2].copy_from_slice(&0x037F_u16.to_le_bytes());
        frame.fpu[24..28].copy_from_slice(&0x1F80_u32.to_le_bytes());
        frame.rip = entry;
        frame.rsp = stack;
        frame.rcx = argument;
        frame.cs = u64::from(USER_CODE);
        frame.ss = u64::from(USER_DATA);
        frame.rflags = 0x202;
        frame
    }

    pub fn is_user(&self) -> bool {
        self.cs & 3 == 3
    }
}

#[unsafe(no_mangle)]
extern "win64" fn nano_interrupt(frame: &mut Frame) {
    let cr2: u64;
    // SAFETY: lectura de un registro de control en anillo 0.
    unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack)) };
    match frame.vector {
        3 if !frame.is_user() => return,
        32..=47 => {
            timer::interrupt(frame.vector as u8);
            if frame.vector == 32 && frame.is_user() {
                crate::power::check_button();
                crate::power::watch(true);
                process::preempt(frame);
            }
            return;
        }
        50..=57 => return crate::irq::interrupt(frame.vector as u32),
        SYSCALL if frame.is_user() => return process::syscall(frame),
        ENTER if !frame.is_user() => return process::enter(frame),
        // Un NMI o un doble fallo no son culpa del proceso.
        vector if frame.is_user() && vector != 2 && vector != 8 => {
            return process::fault(frame, cr2);
        }
        _ => {}
    }
    if crate::STACK.guards(cr2) {
        let _ = writeln!(Serial, "NANO stack.overflow");
    }
    let _ = writeln!(
        Serial,
        "NANO EXCEPTION vector={} error={:#x} rip={:#x} cr2={:#x}",
        frame.vector, frame.error, frame.rip, cr2
    );
    exit(ExitCode::Failure);
}
#[derive(Clone, Copy)]
#[repr(C)]
struct Gate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    attributes: u8,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u64,
}

const CODE_SELECTOR: u16 = 0x08;
const TSS_SELECTOR: u16 = 0x18;
/// Con RPL 3.
const USER_DATA: u16 = 0x28 | 3;
const USER_CODE: u16 = 0x30 | 3;
const DOUBLE_FAULT: usize = 8;
const TSS_BYTES: u64 = 104;

/// Pila aparte para el doble fallo: sigue siendo válida si la normal se desborda.
static FAULT_STACK: GuardedStack<{ 16 * 1024 }> = GuardedStack::new();
/// Pila del kernel al entrar desde un proceso.
static TRAP_STACK: GuardedStack<{ 32 * 1024 }> = GuardedStack::new();
static GDT: Exclusive<[u64; 7]> = Exclusive(UnsafeCell::new([
    0,
    0x00AF_9A00_0000_FFFF,
    0x00CF_9200_0000_FFFF,
    0, // descriptor del TSS, en dos huecos
    0,
    0x00CF_F200_0000_FFFF, // datos de usuario
    0x00AF_FA00_0000_FFFF, // código de usuario
]));
static TSS: Exclusive<[u32; 26]> = Exclusive(UnsafeCell::new([0; 26]));
static IDT: Exclusive<[Gate; VECTORS]> = Exclusive(UnsafeCell::new(
    [Gate {
        offset_low: 0,
        selector: 0,
        ist: 0,
        attributes: 0,
        offset_middle: 0,
        offset_high: 0,
        reserved: 0,
    }; VECTORS],
));

/// Páginas sin mapear bajo las pilas de doble fallo y de entrada al kernel.
pub fn stack_guards() -> [u64; 2] {
    [FAULT_STACK.guard_address(), TRAP_STACK.guard_address()]
}

/// Sustituye las tablas del firmware por las propias.
///
/// # Safety
/// Llamar una sola vez y con las interrupciones deshabilitadas.
pub unsafe fn init_tables() {
    // SAFETY: acceso exclusivo; las tablas son estáticas y siguen válidas.
    unsafe {
        let tss = &mut *TSS.0.get();
        let rsp0 = TRAP_STACK.top() as u64;
        tss[1] = rsp0 as u32;
        tss[2] = (rsp0 >> 32) as u32;
        let ist1 = FAULT_STACK.top() as u64;
        tss[9] = ist1 as u32;
        tss[10] = (ist1 >> 32) as u32;
        tss[25] = (TSS_BYTES as u32) << 16; // sin mapa de E/S

        let gdt = &mut *GDT.0.get();
        let base = tss.as_ptr() as u64;
        gdt[3] = (TSS_BYTES - 1)
            | ((base & 0x00FF_FFFF) << 16)
            | (0x89 << 40)
            | (((base >> 24) & 0xFF) << 56);
        gdt[4] = base >> 32;

        let stubs = &raw const nano_isr_table as u64;
        let idt = &mut *IDT.0.get();
        for (vector, gate) in idt.iter_mut().enumerate() {
            let address = stubs + 16 * vector as u64;
            *gate = Gate {
                offset_low: address as u16,
                selector: CODE_SELECTOR,
                ist: u8::from(vector == DOUBLE_FAULT),
                // Solo las llamadas al sistema se pueden invocar desde el anillo 3.
                attributes: if vector as u64 == SYSCALL { 0xEE } else { 0x8E },
                offset_middle: (address >> 16) as u16,
                offset_high: (address >> 32) as u32,
                reserved: 0,
            };
        }

        let pointer = TablePointer {
            limit: (size_of_val(gdt) - 1) as u16,
            base: gdt.as_ptr() as u64,
        };
        asm!(
            "lgdt [{gdt}]",
            "push 0x08",
            "lea {scratch}, [rip + 2f]",
            "push {scratch}",
            "retfq",
            "2:",
            "mov ax, 0x10",
            "mov ds, ax",
            "mov es, ax",
            "mov ss, ax",
            "mov fs, ax",
            "mov gs, ax",
            gdt = in(reg) &pointer,
            scratch = out(reg) _,
            out("ax") _,
        );
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nostack));

        let pointer = TablePointer {
            limit: (size_of_val(idt) - 1) as u16,
            base: idt.as_ptr() as u64,
        };
        asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack));
    }
}
