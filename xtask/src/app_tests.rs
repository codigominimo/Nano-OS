//! El ciclo de una aplicación en un sistema instalado: instalar desde un disco,
//! ejecutar, reiniciar, actualizar y quitar, sin tocar kernel ni medio.

use crate::{QEMU_SUCCESS, apps, expect, qemu, root};
use std::path::{Path, PathBuf};

const PROMPT: &str = "nano> ";

/// `boot` arranca el sistema instalado con el disco de aplicaciones que se le
/// da y teclea las órdenes.
pub fn run(
    name: &str,
    boot: impl Fn(&Path, &[(&str, &str)]) -> Result<qemu::Run, String>,
) -> Result<(), String> {
    let disk: PathBuf = root().join(format!("build/apps-{name}.img"));
    apps::disk(
        &disk,
        &[
            ("v1.nano", &apps::package("calculator", Some("1.0.0"))?.1),
            ("v2.nano", &apps::package("calculator", Some("1.1.0"))?.1),
            ("bad.nano", b"not a package"),
        ],
    )?;
    let session = |orders: &[&str], wanted: &[&str]| {
        let typed: Vec<(&str, &str)> = orders
            .iter()
            .chain(&["exit"])
            .map(|&order| (PROMPT, order))
            .collect();
        let run = boot(&disk, &typed)?;
        expect(&run, QEMU_SUCCESS, &["NANO READY"]).map_err(|e| format!("{name}: {e}"))?;
        // En orden: cada marca, después de la anterior.
        let mut rest = run.serial.replace('\r', "");
        for mark in wanted {
            let at = rest
                .find(mark)
                .ok_or_else(|| format!("{name}: falta `{mark}`:\n{}", run.serial))?;
            rest.drain(..at + mark.len());
        }
        Ok::<(), String>(())
    };
    session(
        &[
            "nano install /0/bad.nano",
            "nano install /0/v1.nano",
            "nano run nano.calculator 2 + 3",
        ],
        &[
            "not a .nano package",
            "nano.calculator 1.0.0: installed",
            "\n5\n",
            "nano.calculator: exit code 0",
        ],
    )?;
    println!("ok {name}::app-installs-and-runs");
    session(
        &[
            "nano list",
            "nano run nano.calculator 6 x 7",
            "nano install /0/v2.nano",
            "nano list",
        ],
        &[
            "nano.calculator 1.0.0\n",
            "\n42\n",
            "nano.calculator 1.1.0: installed",
            "nano.calculator 1.1.0\n",
        ],
    )?;
    println!("ok {name}::app-survives-reboot-and-upgrades");
    session(
        &[
            "nano remove nano.calculator",
            "nano run nano.calculator 1 + 1",
            "ls /0/home/user/.local/share",
        ],
        &[
            "nano.calculator: removed",
            "nano.calculator: not installed",
            "nano.calculator/",
        ],
    )?;
    println!("ok {name}::app-removes-and-keeps-data");
    Ok(())
}
