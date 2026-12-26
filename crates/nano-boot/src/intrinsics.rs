//! Rutinas de memoria que en Windows aporta la biblioteca de C. En ensamblador
//! para que el compilador no las convierta en llamadas a sí mismas.
//! `extern "C"` en este destino es la ABI Windows x64: rcx, rdx, r8; rsi y rdi deben preservarse.

use core::arch::naked_asm;
use core::ffi::c_void;

/// Sondea, página a página, la pila que va a ocupar un marco de más de 4 KiB
/// (bytes en `rax`), para que no pueda saltarse la página de guarda. No mueve
/// `rsp` y conserva los registros.
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn __chkstk() {
    naked_asm!(
        "push rcx",
        "push rax",
        "lea rcx, [rsp + 24]", // `rsp` del llamador
        "cmp rax, 0x1000",
        "jb 3f",
        "2:",
        "sub rcx, 0x1000",
        "test [rcx], rcx",
        "sub rax, 0x1000",
        "cmp rax, 0x1000",
        "ja 2b",
        "3:",
        "sub rcx, rax",
        "test [rcx], rcx",
        "pop rax",
        "pop rcx",
        "ret",
    )
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(_dest: *mut c_void, _src: *const c_void, _len: usize) -> *mut c_void {
    naked_asm!(
        "push rdi",
        "push rsi",
        "mov rax, rcx",
        "mov rdi, rcx",
        "mov rsi, rdx",
        "mov rcx, r8",
        "rep movsb",
        "pop rsi",
        "pop rdi",
        "ret",
    )
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(_dest: *mut c_void, _src: *const c_void, _len: usize) -> *mut c_void {
    naked_asm!(
        "push rdi",
        "push rsi",
        "mov rax, rcx",
        "mov rdi, rcx",
        "mov rsi, rdx",
        "mov rcx, r8",
        "cmp rdi, rsi",
        "jbe 2f",
        // Destino por encima del origen: copiar hacia atrás.
        "lea rdi, [rdi + rcx - 1]",
        "lea rsi, [rsi + rcx - 1]",
        "std",
        "rep movsb",
        "cld",
        "jmp 3f",
        "2:",
        "rep movsb",
        "3:",
        "pop rsi",
        "pop rdi",
        "ret",
    )
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn memset(_dest: *mut c_void, _value: i32, _len: usize) -> *mut c_void {
    naked_asm!(
        "push rdi",
        "mov r9, rcx",
        "mov rdi, rcx",
        "mov eax, edx",
        "mov rcx, r8",
        "rep stosb",
        "mov rax, r9",
        "pop rdi",
        "ret",
    )
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(_left: *const c_void, _right: *const c_void, _len: usize) -> i32 {
    naked_asm!(
        "xor eax, eax",
        "test r8, r8",
        "jz 3f",
        "2:",
        "movzx eax, byte ptr [rcx]",
        "movzx r9d, byte ptr [rdx]",
        "sub eax, r9d",
        "jnz 3f",
        "inc rcx",
        "inc rdx",
        "dec r8",
        "jnz 2b",
        "3:",
        "ret",
    )
}

/// El `alloc` ya compilado trae tablas de desenrollado que nombran esta
/// rutina. Con `panic = "abort"` nada desenrolla, así que no se llama nunca.
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn __CxxFrameHandler3() {
    naked_asm!("ud2")
}
