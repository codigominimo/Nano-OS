//! Pasa argumentos inválidos a las llamadas y comprueba que solo recibe errores.
#![no_std]
#![no_main]

use nano_user::{call, error, log, program, send, syscall};

program!(main);

fn main(pid: u64) -> u64 {
    let kernel = 0x10_0000_u64;
    let read_only = main as *const () as u64;
    let checks = [
        // SAFETY (todas): el kernel debe rechazar los punteros sin usarlos.
        unsafe { syscall(call::VERSION, 0, 0, 0) } == nano_abi_version(),
        unsafe { syscall(call::LOG, kernel, 4, 0) } == error::BAD_ADDRESS,
        unsafe { syscall(call::LOG, u64::MAX - 1, 4, 0) } == error::BAD_ADDRESS,
        unsafe { syscall(call::SEND, 99, 0, 0) } == error::NO_PROCESS,
        unsafe { syscall(call::SEND, pid, kernel, 4) } == error::BAD_ADDRESS,
        unsafe { syscall(call::SEND, pid, read_only, 65) } == error::TOO_BIG,
        unsafe { syscall(call::RECEIVE, kernel, 0, 0) } == error::BAD_ADDRESS,
        unsafe { syscall(call::RECEIVE, read_only, 0, 0) } == error::BAD_ADDRESS,
        unsafe { syscall(999, 0, 0, 0) } == error::NO_SUCH_CALL,
        // Como servicio no tiene pantalla, órdenes ni red (de momento, x86-64).
        cfg!(not(target_arch = "x86_64"))
            || [call::DISPLAY_OPEN, call::COMMAND, call::NET_RECEIVE]
                .iter()
                .all(|&number| unsafe { syscall(number, 0, 0, 0) } == error::DENIED),
        // Llena su propio buzón.
        (0..4).all(|_| send(pid, b"x").is_ok()) && send(pid, b"x") == Err(error::FULL),
    ];
    if checks.iter().all(|&ok| ok) {
        log("arguments rejected");
        0
    } else {
        1
    }
}

fn nano_abi_version() -> u64 {
    4
}
