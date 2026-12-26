//! ARM64 y RISC-V en las máquinas `virt`: la misma batería básica en ambas.

use crate::{QEMU_FAILURE, QEMU_SUCCESS, TIMEOUT, cargo, expect, qemu, root};
use std::env;
use std::path::PathBuf;

pub struct Machine {
    pub name: &'static str,
    target: &'static str,
    qemu: &'static str,
    args: &'static [&'static str],
}

pub const MACHINES: [Machine; 2] = [
    Machine {
        name: "arm64",
        target: "aarch64-unknown-none-softfloat",
        qemu: "qemu-system-aarch64",
        args: &[
            "-machine",
            "virt",
            "-cpu",
            "cortex-a57",
            "-semihosting-config",
            "enable=on,target=native",
        ],
    },
    Machine {
        name: "riscv64",
        target: "riscv64imac-unknown-none-elf",
        qemu: "qemu-system-riscv64",
        args: &["-machine", "virt", "-bios", "default"],
    },
];

fn build(machine: &Machine, feature: Option<&str>) -> Result<PathBuf, String> {
    let mut args = vec![
        "build",
        "--package",
        "nano-virt",
        "--release",
        "--target",
        machine.target,
    ];
    if let Some(feature) = feature {
        args.extend(["--features", feature]);
    }
    cargo(&args)?;
    let target = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"));
    Ok(target.join(machine.target).join("release/nano-virt"))
}

fn boot(machine: &Machine, feature: Option<&str>) -> Result<qemu::Run, String> {
    let kernel = build(machine, feature)?;
    qemu::kernel(machine.qemu, machine.args, &kernel, TIMEOUT)
}

/// Arranca y muestra la consola.
pub fn run(name: &str) -> Result<(), String> {
    let machine = MACHINES
        .iter()
        .find(|m| m.name == name)
        .ok_or("uso: cargo xtask virt <arm64|riscv64>")?;
    let run = boot(machine, None)?;
    print!("{}", run.serial);
    expect(&run, QEMU_SUCCESS, &["NANO READY"])
}

pub fn test() -> Result<(), String> {
    let cases: [(Option<&str>, i32, &[&str]); 6] = [
        (
            None,
            QEMU_SUCCESS,
            &[
                "NANO boot",
                "NANO cpu.exceptions=ok",
                "NANO mem.usable_kib=",
                "NANO mem.frames=ok",
                "NANO heap=ok",
                "NANO paging=ok",
                "NANO timer=ok",
                "NANO READY",
            ],
        ),
        (
            Some("selftest-panic"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO PANIC", "selftest"],
        ),
        (
            Some("selftest-null"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION fault=Read address=0x0 "],
        ),
        (
            Some("selftest-write-code"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION fault=Write "],
        ),
        (
            Some("selftest-exec-data"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION fault=Execute "],
        ),
        (
            Some("selftest-overflow"),
            QEMU_FAILURE,
            &[
                "NANO timer=ok",
                "NANO stack.overflow",
                "NANO EXCEPTION fault=Write ",
            ],
        ),
    ];
    for machine in &MACHINES {
        for (feature, code, markers) in cases {
            let name = feature.unwrap_or("boot");
            let run = boot(machine, feature)?;
            expect(&run, code, markers).map_err(|e| format!("{} {name}: {e}", machine.name))?;
            println!("ok {}::{name}", machine.name);
        }
    }
    Ok(())
}
