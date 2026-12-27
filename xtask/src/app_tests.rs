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
            ("explorer.nano", &apps::package("explorer", None)?.1),
            ("note.txt", b"hello"),
        ],
    )?;
    // Cada orden, con el indicador que la pide.
    let talk = |typed: &[(&str, &str)], wanted: &[&str]| {
        let run = boot(&disk, typed)?;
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
    let session = |orders: &[&str], wanted: &[&str]| {
        let typed: Vec<(&str, &str)> = orders
            .iter()
            .chain(&["exit"])
            .map(|&order| (PROMPT, order))
            .collect();
        talk(&typed, wanted)
    };
    talk(
        &[
            (PROMPT, "nano install /0/explorer.nano"),
            (PROMPT, "nano run nano.explorer /0"),
            (PROMPT, "nano run nano.explorer"),
            ("explorer /> ", "cd 0"),
            ("explorer /0> ", "info note.txt"),
            ("explorer /0> ", "info none"),
            ("explorer /0> ", "exit"),
            (PROMPT, "exit"),
        ],
        &[
            "nano.explorer 1.0.0: installed",
            "note.txt  5\n",
            "nano.explorer: exit code 0",
            "/0/note.txt: file, 5 bytes",
            "/0/none: no such file or directory",
            "nano.explorer: exit code 0",
        ],
    )?;
    println!("ok {name}::app-reads-files-and-input");
    session(
        &[
            "cd /0",
            "mkdir -p work/deep",
            "echo alpha > work/deep/words",
            "echo beta >> work/deep/words",
            "cat work/deep/words | grep -n be | wc -l",
            // Flecha arriba: repite la anterior.
            "\x1b[A",
            "cp -r work copy",
            "rm -r work",
            "ls -l copy/deep",
            // Tab completa la orden y la ruta.
            "hea\t-n 1 copy/de\twor\t",
            "rm -r copy",
            "history",
        ],
        &[
            "\n1\n",
            "\n1\n",
            "-         11 words\n",
            "\nalpha\n",
            "  cd /0\n",
        ],
    )?;
    println!("ok {name}::console-commands");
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
