// Lo que necesita un binario de controlador además de su código. Se incluye con
// `include!`: define el manejador de pánico y un asignador que siempre falla.

/// Los controladores no usan el heap: el núcleo portable lo nombra, nada más.
struct NoHeap;

// SAFETY: devolver nulo es una respuesta válida a cualquier reserva.
unsafe impl core::alloc::GlobalAlloc for NoHeap {
    unsafe fn alloc(&self, _: core::alloc::Layout) -> *mut u8 {
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
}

#[global_allocator]
static HEAP: NoHeap = NoHeap;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // SAFETY: excepción de instrucción inválida, que atiende el kernel.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("ud2", options(noreturn));
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("udf #0", options(noreturn));
        #[cfg(target_arch = "riscv64")]
        core::arch::asm!("unimp", options(noreturn));
    }
}
