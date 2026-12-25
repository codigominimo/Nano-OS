//! Comprobaciones que solo existen en las imágenes de prueba (una por feature).

use nano_kernel::memory::FrameAllocator;

// Las pruebas que no retornan dejan código muerto detrás.
#[allow(unreachable_code)]
pub fn run(_frames: &mut FrameAllocator, _tsc_khz: u64) {
    #[cfg(feature = "selftest-panic")]
    panic!("selftest");

    #[cfg(feature = "selftest-fault")]
    crate::cpu::invalid_opcode();

    // Leer la página nula.
    #[cfg(feature = "selftest-null")]
    // SAFETY: provoca #PF a propósito.
    unsafe {
        core::arch::asm!("mov rax, [0]", out("rax") _);
    }

    // Escribir sobre el código.
    #[cfg(feature = "selftest-write-code")]
    // SAFETY: provoca #PF a propósito.
    unsafe {
        (run as *const () as *mut u8).write_volatile(0xC3);
    }

    // Ejecutar datos.
    #[cfg(feature = "selftest-exec-data")]
    {
        static RET: crate::Exclusive<u8> = crate::Exclusive(core::cell::UnsafeCell::new(0xC3));
        // SAFETY: provoca #PF a propósito antes de ejecutar nada.
        unsafe {
            let function: extern "C" fn() = core::mem::transmute(RET.0.get());
            function();
        }
    }

    #[cfg(feature = "selftest-overflow")]
    {
        core::hint::black_box(recurse(0));
    }

    #[cfg(feature = "selftest-memory")]
    memory(_frames);

    #[cfg(feature = "selftest-timer")]
    timer(_tsc_khz);
}

#[cfg(feature = "selftest-overflow")]
#[allow(unconditional_recursion)]
fn recurse(depth: u64) -> u64 {
    let block = core::hint::black_box([depth; 64]);
    recurse(depth + 1) + block[63]
}

/// Agota los marcos libres (incluida la memoria recuperada) y el heap.
#[cfg(feature = "selftest-memory")]
fn memory(frames: &mut FrameAllocator) {
    use alloc::vec::Vec;
    use core::fmt::Write;

    let free = frames.free_bytes();
    // La lista de marcos se enlaza dentro de ellos mismos.
    let (mut head, mut count) = (0_u64, 0_u64);
    while let Some(frame) = frames.alloc() {
        // SAFETY: marco recién reservado y mapeado.
        // Palabra a palabra: un marco entero en la pila exigiría `__chkstk`.
        unsafe {
            let words = frame as *mut u64;
            for i in 1..512 {
                words.add(i).write_volatile(frame);
            }
            words.write_volatile(head);
        }
        head = frame;
        count += 1;
    }
    if count * 4096 != free {
        crate::fail("faltan marcos libres");
    }
    while head != 0 {
        // SAFETY: seguimos la lista construida arriba.
        let (next, last) = unsafe {
            let words = head as *const u64;
            (words.read_volatile(), words.add(511).read_volatile())
        };
        if last != head || frames.free(head).is_err() {
            crate::fail("un marco perdió su contenido");
        }
        head = next;
    }
    if frames.free_bytes() != free {
        crate::fail("la memoria libre no se recupera");
    }

    let mut huge: Vec<u8> = Vec::new();
    if huge.try_reserve_exact(crate::heap::BYTES * 2).is_ok() {
        crate::fail("el heap aceptó una reserva imposible");
    }
    let _ = writeln!(crate::Serial, "NANO selftest.memory=ok frames={count}");
}

/// Medio segundo de ticks frente al TSC, con un 20 % de margen.
#[cfg(feature = "selftest-timer")]
fn timer(tsc_khz: u64) {
    use core::fmt::Write;

    const TICKS: u64 = 50;
    // SAFETY: el temporizador ya se comprobó.
    let Some(cycles) = (unsafe { crate::timer::wait_ticks(TICKS, tsc_khz * 5000) }) else {
        crate::fail("el temporizador se detuvo");
    };
    let elapsed_ms = cycles / tsc_khz.max(1);
    let expected_ms = TICKS * 1000 / crate::timer::HZ;
    let _ = writeln!(
        crate::Serial,
        "NANO selftest.timer_ms={elapsed_ms} expected={expected_ms}"
    );
    if elapsed_ms.abs_diff(expected_ms) * 5 > expected_ms {
        crate::fail("el temporizador no concuerda con el TSC");
    }
}
