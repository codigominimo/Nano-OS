//! `virt` de AArch64: EL1, PL011, GICv2, temporizador genérico y salida por
//! semihosting.

use crate::{BREAKPOINT_SEEN, Fault, TICKS, Trap};
use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::sync::atomic::AtomicU32;
use core::sync::atomic::{AtomicU64, Ordering};
use nano_driver::irq::Served;
use nano_kernel::paging39::Arch;

pub const NAME: &str = "aarch64";
pub const PAGING: Arch = Arch::Aarch64;
pub const MODULE_ARCH: nano_kernel::module::Arch = nano_kernel::module::Arch::Aarch64;
pub const ELF_MACHINE: u16 = nano_kernel::elf::AARCH64;
/// Nombre corto y largo del ejecutable de arranque.
pub const BOOT_FILE: (&[u8; 11], Option<&str>) = (b"BOOTAA64EFI", None);
pub const DRIVER_PACKAGE: u16 = nano_kernel::package::ARCH_AARCH64_DRIVER;
pub const PROGRAM_PACKAGE: u16 = nano_kernel::package::ARCH_AARCH64;

/// Hace visible a la búsqueda de instrucciones el código recién escrito.
pub fn sync_code(start: u64, length: u64) {
    // SAFETY: mantenimiento de cachés sobre memoria propia mapeada.
    unsafe {
        for line in (start..start + length).step_by(16) {
            asm!("dc cvau, {}", in(reg) line);
        }
        asm!("dsb ish", "ic iallu", "dsb ish", "isb");
    }
}
const UART: u64 = 0x0900_0000;
const GICD: u64 = 0x0800_0000;
/// Marco GICv2m: una escritura en `SETSPI` levanta esa interrupción.
const V2M: u64 = 0x0802_0000;
const V2M_TYPER: u64 = V2M + 0x008;
const V2M_SETSPI: u64 = V2M + 0x040;
const GICC: u64 = 0x0801_0000;
/// PL031: cuenta segundos desde 1970.
const RTC: u64 = 0x0901_0000;
pub const DEVICES: &[u64] = &[UART, GICD, GICC, V2M, RTC];

pub use nano_kernel::smmu::Smmu as Iommu;
pub const IOMMU_NAME: &str = "smmuv3";
/// Registros de la SMMU: dos páginas de 64 KiB, de las que se usa su comienzo.
pub const IOMMU_PAGES: &[u64] = &[0, 0x1_0000];

/// Antes de avisar a la unidad, que lo escrito en memoria sea visible.
pub fn barrier() {
    // SAFETY: solo ordena accesos.
    unsafe { asm!("dsb sy") };
}

/// Página donde caen los avisos por mensaje: el marco GICv2m.
pub fn message_page() -> Option<u64> {
    Some(V2M)
}

pub fn rtc() -> u64 {
    u64::from(read32(RTC))
}
/// `ret`.
#[allow(dead_code)]
pub const RETURN: u32 = 0xD65F_03C0;
/// Interrupción del temporizador físico.
const TIMER_IRQ: u32 = 30;

// El kernel corre con SP_EL0; las excepciones cambian solas a SP_EL1, así que un
// desbordamiento de pila se puede informar.
global_asm!(
    r#"
    .section .text.boot, "ax"
    .global _start
_start:
    msr spsel, #1
    ldr x1, =__trap_stack_top
    mov sp, x1
    msr spsel, #0
    ldr x1, =__stack_top
    mov sp, x1
    ldr x1, =vectors
    msr vbar_el1, x1
    isb
    bl kernel_main

    .section .text.vectors, "ax"
.macro vector kind
    .balign 0x80
    sub sp, sp, #176
    stp x0, x1, [sp]
    mov x0, #\kind
    b trap_common
.endm
    .balign 0x800
vectors:
    vector 0
    vector 1
    .rept 6
    vector 2
    .endr
    // Desde modo usuario, `SP_EL1` apunta al contexto del proceso.
    .balign 0x80
    stp x0, x1, [sp]
    mov x0, #0
    b user_exit
    .balign 0x80
    stp x0, x1, [sp]
    mov x0, #1
    b user_exit
    .rept 6
    vector 2
    .endr

// run_user(contexto) -> clase: 0 excepción, 1 interrupción.
    .global run_user
run_user:
    msr daifset, #2
    add x1, x0, #272
    stp x19, x20, [x1]
    stp x21, x22, [x1, #16]
    stp x23, x24, [x1, #32]
    stp x25, x26, [x1, #48]
    stp x27, x28, [x1, #64]
    stp x29, x30, [x1, #80]
    mov x2, sp
    str x2, [x1, #96]
    msr spsel, #1
    mov sp, x0
    ldp x2, x3, [sp, #248]
    msr sp_el0, x2
    msr elr_el1, x3
    ldr x2, [sp, #264]
    msr spsr_el1, x2
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    ldr x30, [sp, #240]
    ldp x0, x1, [sp]
    eret

user_exit:
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    str x30, [sp, #240]
    mrs x2, sp_el0
    mrs x3, elr_el1
    stp x2, x3, [sp, #248]
    mrs x2, spsr_el1
    str x2, [sp, #264]
    add x1, sp, #272
    ldr x2, =__trap_stack_top
    mov sp, x2
    msr spsel, #0
    ldp x19, x20, [x1]
    ldp x21, x22, [x1, #16]
    ldp x23, x24, [x1, #32]
    ldp x25, x26, [x1, #48]
    ldp x27, x28, [x1, #64]
    ldp x29, x30, [x1, #80]
    ldr x2, [x1, #96]
    mov sp, x2
    msr daifclr, #2
    ret

trap_common:
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x30, [sp, #144]
    bl nano_trap
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x30, [sp, #144]
    ldp x0, x1, [sp]
    add sp, sp, #176
    eret
    "#
);

unsafe extern "C" {
    fn run_user(context: *mut Context) -> u64;
}

/// Registros de un proceso (`x0`-`x30`, pila, contador y estado) y, detrás,
/// los que el kernel conserva mientras él corre.
#[repr(C, align(16))]
pub struct Context {
    registers: [u64; 31],
    stack: u64,
    pc: u64,
    state: u64,
    kernel: [u64; 14],
}

impl Context {
    pub fn new(entry: u64, stack: u64, argument: u64) -> Self {
        let mut registers = [0; 31];
        registers[0] = argument;
        Self {
            registers,
            stack,
            pc: entry,
            // EL0 con las interrupciones abiertas.
            state: 0,
            kernel: [0; 14],
        }
    }

    /// Ejecuta el proceso hasta que vuelva al kernel.
    pub fn run(&mut self) -> Trap {
        // SAFETY: el contexto tiene la forma que espera `run_user` y las
        // tablas del proceso están activas.
        if unsafe { run_user(self) } == 1 {
            interrupt();
            return Trap::Timer;
        }
        let (syndrome, address): (u64, u64);
        // SAFETY: registros de la excepción que acaba de ocurrir.
        unsafe {
            asm!("mrs {}, esr_el1", out(reg) syndrome);
            asm!("mrs {}, far_el1", out(reg) address);
        }
        match syndrome >> 26 {
            // `svc`: `pc` ya apunta a la instrucción siguiente.
            0x15 => Trap::Call {
                number: self.registers[8],
                arguments: [self.registers[0], self.registers[1], self.registers[2]],
            },
            0x20 | 0x24 => Trap::Fault {
                address,
                cause: syndrome,
            },
            _ => Trap::Fault {
                address: self.pc,
                cause: syndrome,
            },
        }
    }

    pub fn set_result(&mut self, value: u64) {
        self.registers[0] = value;
    }

    /// Que repita la última llamada.
    pub fn retry(&mut self) {
        self.pc -= 4;
    }
}

/// Cambia el espacio de direcciones.
pub fn set_root(root: u64) {
    // SAFETY: todas las raíces contienen las tablas del kernel.
    unsafe {
        asm!("dsb ish", "msr ttbr0_el1, {}", "isb", "tlbi vmalle1", "dsb ish", "isb", in(reg) root);
    }
}

pub fn reboot() -> ! {
    // PSCI SYSTEM_RESET; en las máquinas `virt` sin EL2 propio va por `hvc`.
    // SAFETY: el firmware reinicia la máquina.
    unsafe { asm!("hvc #0", in("x0") 0x8400_0009_u64, options(noreturn)) };
}

/// Atiende la interrupción pendiente.
fn interrupt() {
    let id = read32(GICC + 0x0C);
    let line = id & 0x3FF;
    if line == TIMER_IRQ {
        TICKS.store(TICKS.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
        arm(INTERVAL.load(Ordering::Relaxed));
    } else if (32..1020).contains(&line) {
        match nano_driver::irq::dispatch(line) {
            // Un mensaje sin dueño no se repite; una línea, sí.
            Served::Nobody if message_line(line) => {}
            Served::Nobody => write32(GICD + 0x180 + u64::from(line / 32) * 4, 1 << (line % 32)),
            Served::First(vendor, id) => {
                crate::println!("NANO irq=ok source={line} device={vendor:04x}:{id:04x}")
            }
            Served::Again => {}
        }
    }
    write32(GICC + 0x10, id);
}

static INTERVAL: AtomicU64 = AtomicU64::new(0);

/// La primera de las cuatro líneas INTx de PCIe.
pub const PCI_IRQ: u32 = 35;
/// Las líneas 32 a 95 que han pedido los controladores.
static LINES: AtomicU64 = AtomicU64::new(0);
/// Las que da GICv2m, repartidas en orden.
static NEXT_MESSAGE: AtomicU32 = AtomicU32::new(0);

fn message_range() -> (u32, u32) {
    let typer = read32(V2M_TYPER);
    (typer >> 16 & 0x3FF, typer & 0x3FF)
}

fn message_line(line: u32) -> bool {
    let (first, count) = message_range();
    (first..first + count).contains(&line)
}

/// El GIC no depende del árbol.
pub fn interrupts_init(_aia: bool) {}

/// Dónde escribir y qué línea, para un aviso por mensaje.
pub fn msi() -> Option<(u32, u32)> {
    let (first, count) = message_range();
    let next = NEXT_MESSAGE.load(Ordering::Relaxed);
    let line = first + next;
    if first < 32 || next >= count || line >= 96 {
        return None;
    }
    NEXT_MESSAGE.store(next + 1, Ordering::Relaxed);
    Some((V2M_SETSPI as u32, line))
}

pub fn msi_enable(line: u32) {
    // Por flanco: bit alto del par de cada línea en ICFGR.
    let at = GICD + 0xC00 + u64::from(line / 16) * 4;
    write32(at, read32(at) | 2 << (line % 16 * 2));
    irq_enable(line);
}

pub fn irq_enable(line: u32) {
    LINES.fetch_or(1 << (line - 32), Ordering::Relaxed);
    // Destino: el procesador 0.
    // SAFETY: registro de un byte del distribuidor.
    unsafe { ((GICD + 0x800 + u64::from(line)) as *mut u8).write_volatile(1) };
    write32(GICD + 0x100 + u64::from(line / 32) * 4, 1 << (line % 32));
}

fn write32(address: u64, value: u32) {
    // SAFETY: registro de un dispositivo de la máquina, mapeado como tal.
    unsafe { (address as *mut u32).write_volatile(value) }
}

fn read32(address: u64) -> u32 {
    // SAFETY: igual que `write32`.
    unsafe { (address as *const u32).read_volatile() }
}

pub fn init_console() {}

pub fn get() -> Option<u8> {
    // FR.RXFE: nada que leer.
    (read32(UART + 0x18) & (1 << 4) == 0).then(|| read32(UART) as u8)
}

pub fn put(byte: u8) {
    while read32(UART + 0x18) & (1 << 5) != 0 {}
    write32(UART, u32::from(byte));
}

pub fn exit(code: u32) -> ! {
    // SYS_EXIT con ADP_Stopped_ApplicationExit.
    let block = [0x20026_u64, u64::from(code)];
    // SAFETY: llamada de semihosting; QEMU termina.
    unsafe {
        asm!("hlt #0xf000", in("x0") 0x18_u64, in("x1") block.as_ptr());
    }
    loop {
        // SAFETY: esperar no tiene efectos.
        unsafe { asm!("wfi") };
    }
}

/// Con un ELF, QEMU deja el árbol al principio de la RAM.
pub fn device_tree(argument: u64) -> u64 {
    if argument == 0 { 0x4000_0000 } else { argument }
}

pub fn breakpoint() {
    // SAFETY: el manejador salta la instrucción.
    unsafe { asm!("brk #0") };
}

/// # Safety
/// Las tablas deben mapear en identidad todo lo que se esté usando.
pub unsafe fn enable_paging(root: u64) {
    // Atributo 0: memoria normal; 1: dispositivo.
    const MAIR: u64 = 0xFF;
    // 39 bits, gránulo de 4 KiB, cacheable y compartible; sin TTBR1.
    const TCR: u64 = 25 | (1 << 8) | (1 << 10) | (3 << 12) | (1 << 23) | (2 << 32);
    // SAFETY: responsabilidad del llamante.
    unsafe {
        asm!(
            "dsb sy",
            "msr mair_el1, {mair}",
            "msr tcr_el1, {tcr}",
            "msr ttbr0_el1, {root}",
            "tlbi vmalle1",
            "dsb sy",
            "isb",
            "mrs {scratch}, sctlr_el1",
            // MMU, caché de datos y de instrucciones.
            "orr {scratch}, {scratch}, #1",
            "orr {scratch}, {scratch}, #4",
            "orr {scratch}, {scratch}, #0x1000",
            "msr sctlr_el1, {scratch}",
            "isb",
            mair = in(reg) MAIR,
            tcr = in(reg) TCR,
            root = in(reg) root,
            scratch = out(reg) _,
        );
    }
}

pub fn idle() {
    // SAFETY: esperar una interrupción no tiene otros efectos.
    unsafe { asm!("wfi") };
}

pub fn counter() -> u64 {
    let value;
    // SAFETY: lectura del contador.
    unsafe { asm!("mrs {}, cntpct_el0", out(reg) value) };
    value
}

pub fn timer_frequency(_from_tree: u64) -> u64 {
    let value;
    // SAFETY: lectura de un registro.
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) value) };
    value
}

fn arm(interval: u64) {
    // SAFETY: programa el temporizador de esta CPU.
    unsafe {
        asm!("msr cntp_tval_el0, {}", in(reg) interval);
        asm!("msr cntp_ctl_el0, {}", in(reg) 1_u64);
    }
}

/// Se puede esperar a una interrupción: el temporizador acabará despertando.
static TICKING: AtomicU32 = AtomicU32::new(0);

/// El `wait` de los controladores. Con las interrupciones enmascaradas, como
/// dentro del kernel, `wfi` despierta igual y se atiende aquí.
pub extern "C" fn wait() {
    if TICKING.load(Ordering::Relaxed) != 0 {
        idle();
        interrupt();
    }
}

pub fn timer_start(interval: u64) {
    TICKING.store(1, Ordering::Relaxed);
    INTERVAL.store(interval, Ordering::Relaxed);
    write32(GICD, 1);
    // El firmware puede haber dejado otras habilitadas.
    for bank in 0..4 {
        write32(GICD + 0x180 + bank * 4, u32::MAX);
    }
    write32(GICD + 0x100, 1 << TIMER_IRQ);
    let lines = LINES.load(Ordering::Relaxed);
    write32(GICD + 0x104, lines as u32);
    write32(GICD + 0x108, (lines >> 32) as u32);
    write32(GICC + 4, 0xFF);
    write32(GICC, 1);
    arm(interval);
    // SAFETY: los vectores están cargados.
    unsafe { asm!("msr daifclr, #2") };
}

pub fn timer_stop() {
    TICKING.store(0, Ordering::Relaxed);
    // SAFETY: enmascara las interrupciones y apaga el temporizador.
    unsafe {
        asm!("msr daifset, #2");
        asm!("msr cntp_ctl_el0, xzr");
    }
}

/// # Safety
/// Solo para provocar un fallo.
#[allow(dead_code)]
pub unsafe fn load(address: u64) {
    // SAFETY: responsabilidad del llamante.
    unsafe { asm!("ldr {0}, [{1}]", out(reg) _, in(reg) address) };
}

/// # Safety
/// Solo para provocar un fallo.
#[allow(dead_code)]
pub unsafe fn store(address: u64) {
    // SAFETY: responsabilidad del llamante.
    unsafe { asm!("str xzr, [{}]", in(reg) address) };
}

/// `kind`: 0 síncrona del kernel, 1 interrupción, 2 cualquier otra.
#[unsafe(no_mangle)]
extern "C" fn nano_trap(kind: u64) {
    if kind == 1 {
        return interrupt();
    }
    let (syndrome, address, pc): (u64, u64, u64);
    // SAFETY: registros de la excepción en curso.
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) syndrome);
        asm!("mrs {}, far_el1", out(reg) address);
        asm!("mrs {}, elr_el1", out(reg) pc);
    }
    let class = syndrome >> 26;
    if kind == 0 && class == 0x3C {
        BREAKPOINT_SEEN.store(true, Ordering::Relaxed);
        // SAFETY: vuelve a la instrucción siguiente a `brk`.
        unsafe { asm!("msr elr_el1, {}", in(reg) pc + 4) };
        return;
    }
    let what = match class {
        0x25 if syndrome & (1 << 6) != 0 => Fault::Write,
        0x25 => Fault::Read,
        0x21 => Fault::Execute,
        _ => Fault::Other,
    };
    crate::fault(what, address, syndrome)
}
