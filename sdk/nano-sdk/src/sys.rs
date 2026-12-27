//! La única parte que depende de la arquitectura.

use core::arch::asm;

/// # Safety
/// Los punteros que se pasen deben ser válidos para la llamada.
pub(crate) unsafe fn call(number: u64, first: u64, second: u64, third: u64) -> u64 {
    let result;
    // SAFETY: el kernel conserva todos los registros salvo el del resultado.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        asm!(
            "int 0x30",
            inlateout("rax") number => result,
            in("rdi") first,
            in("rsi") second,
            in("rdx") third,
        );
        #[cfg(target_arch = "aarch64")]
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") first => result,
            in("x1") second,
            in("x2") third,
        );
        #[cfg(target_arch = "riscv64")]
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") first => result,
            in("a1") second,
            in("a2") third,
        );
    }
    result
}
