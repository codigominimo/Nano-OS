//! El ciclo de una aplicación en un sistema instalado: instalar desde un disco,
//! ejecutar, reiniciar, actualizar y quitar, sin tocar kernel ni medio.

use crate::{QEMU_SUCCESS, apps, expect, qemu, root};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

const PROMPT: &str = "$ ";

fn prompted<'a>(orders: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    orders
        .iter()
        .chain(&["exit"])
        .map(|&o| (PROMPT, o))
        .collect()
}

/// Teclea y busca cada marca, en orden, en lo que sale.
fn check(
    name: &str,
    boot: &impl Fn(&Path, &[(&str, &str)]) -> Result<qemu::Run, String>,
    disk: &Path,
    typed: &[(&str, &str)],
    wanted: &[&str],
) -> Result<(), String> {
    let run = boot(disk, typed)?;
    expect(&run, QEMU_SUCCESS, &["NANO READY"]).map_err(|e| format!("{name}: {e}"))?;
    let mut rest = run.serial.replace('\r', "");
    for mark in wanted {
        let at = rest
            .find(mark)
            .ok_or_else(|| format!("{name}: falta `{mark}`:\n{}", run.serial))?;
        rest.drain(..at + mark.len());
    }
    Ok(())
}

/// Sirve `hello` por HTTP sin cifrar a quien lo pida.
fn web() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 6\r\n\r\nhello\n");
        }
    });
    Ok(port)
}

/// Las órdenes de la consola; `boot` necesita además una tarjeta de red.
pub fn console(
    name: &str,
    boot: impl Fn(&Path, &[(&str, &str)]) -> Result<qemu::Run, String>,
) -> Result<(), String> {
    let disk: PathBuf = root().join(format!("build/console-{name}.img"));
    apps::disk(&disk, &[("note.txt", b"hello")])?;
    let session =
        |orders: &[&str], wanted: &[&str]| check(name, &boot, &disk, &prompted(orders), wanted);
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
            "-rw-r--r-- root             11 words\n",
            "\nalpha\n",
            "  cd /0\n",
        ],
    )?;
    println!("ok {name}::console-commands");
    session(
        &[
            "lspci",
            "lsmod",
            "lshw -v",
            "date",
            "uptime",
            "echo abc | sha256sum",
            "mkdir /0/found",
            "echo abc > /0/found/x",
            "find /0/found",
            "du -s /0/found",
            "stat /0/found/x",
            "hexdump /0/found/x",
        ],
        &[
            "\n00:",
            "virtio-blk=active",
            "pci-class:01.00.00  virtio-blk",
            " mem=0x",
            "pci without driver: ",
            " UTC 20",
            "\nup 0:",
            "edeaaff3f1774ad2",
            "\n/0/found/x\n",
            "1\t/0/found\n",
            "Size: 4\n",
            "00000000  61 62 63 0a",
        ],
    )?;
    println!("ok {name}::system-commands");
    let fetch = format!("wget -O got http://10.0.2.2:{}/", web()?);
    session(
        &["cd /0", "ip addr", "ping -c 2 10.0.2.2", &fetch, "cat got"],
        &[
            "inet 10.0.2.15/24",
            "2 packets transmitted, 2 received",
            "'got' saved [6]",
            "\nhello\n",
        ],
    )?;
    println!("ok {name}::network-commands");
    // Va la última: deja el disco con un usuario con contraseña.
    check(
        name,
        &boot,
        &disk,
        &[
            (PROMPT, "echo keep > /0/note.txt"),
            (PROMPT, "adduser ana"),
            ("New password: ", "secret"),
            ("Retype new password: ", "secret"),
            (PROMPT, "su ana"),
            ("ana@nanoos:~$ ", "pwd"),
            ("ana@nanoos:~$ ", "exit"),
            (PROMPT, "logout"),
            ("login: ", "ana"),
            ("Password: ", "wrong"),
            ("login: ", "ana"),
            ("Password: ", "secret"),
            ("ana@nanoos:~$ ", "id"),
            ("ana@nanoos:~$ ", "echo x > /0/note.txt"),
            ("ana@nanoos:~$ ", "ls -l /0/note.txt"),
            ("ana@nanoos:~$ ", "ausearch"),
            ("ana@nanoos:~$ ", "su user"),
            (PROMPT, "ausearch"),
            (PROMPT, "ausearch -v"),
            (PROMPT, "rm /0/nano/security.log"),
            (PROMPT, "ausearch -v"),
            (PROMPT, "ausearch -r"),
            (PROMPT, "ausearch -v"),
            (PROMPT, "echo x >> /0/nano/security.log"),
            (PROMPT, "ausearch -v"),
            (PROMPT, "exit"),
            ("ana@nanoos:~$ ", "exit"),
        ],
        &[
            "/0/home/ana\n",
            "Login incorrect",
            "user=ana role=normal",
            "permission denied",
            "-rw-r--r-- root",
            "ausearch: permission denied",
            "type=login-failed",
            "type=file-denied",
            "log intact, lines",
            "does not match the firmware anchor",
            "anchor updated",
            "log intact, lines",
            "log altered at line",
        ],
    )?;
    check(
        name,
        &boot,
        &disk,
        &[("login: ", "user"), (PROMPT, "whoami"), (PROMPT, "exit")],
        &["login: ", "\nuser\n"],
    )?;
    println!("ok {name}::users-and-passwords");
    // Apagar puede acabar QEMU con otro código: basta lo que escribe.
    let run = boot(&disk, &[("login: ", "user"), (PROMPT, "poweroff")])?;
    if !run.serial.contains("NANO shutdown drivers=") {
        return Err(format!("{name}: falta la parada:\n{}", run.serial));
    }
    println!("ok {name}::poweroff-stops-drivers");
    Ok(())
}

/// `boot` arranca el sistema instalado con el disco de aplicaciones que se le
/// da y teclea las órdenes.
pub fn run(
    name: &str,
    boot: impl Fn(&Path, &[(&str, &str)]) -> Result<qemu::Run, String>,
) -> Result<(), String> {
    let disk: PathBuf = root().join(format!("build/apps-{name}.img"));
    // Uno bien hecho, pero sin firmar.
    let unsigned = root().join("sdk/examples/hello");
    nano_cli::build(&unsigned, None)?;
    let unsigned = nano_cli::package(&unsigned, None, None)?.1;
    apps::disk(
        &disk,
        &[
            ("open.nano", &unsigned),
            ("v1.nano", &apps::package("calculator", Some("1.0.0"))?.1),
            ("v2.nano", &apps::package("calculator", Some("1.1.0"))?.1),
            ("bad.nano", b"not a package"),
            ("explorer.nano", &apps::package("explorer", None)?.1),
            ("note.txt", b"hello"),
            ("notes.nano", &apps::package("notes", None)?.1),
            ("deep.nano", &apps::package("deep", None)?.1),
            ("square.nano", &apps::package("square", None)?.1),
        ],
    )?;
    let talk = |typed: &[(&str, &str)], wanted: &[&str]| check(name, &boot, &disk, typed, wanted);
    let session = |orders: &[&str], wanted: &[&str]| talk(&prompted(orders), wanted);
    talk(
        &[
            (PROMPT, "nano install /0/open.nano"),
            (PROMPT, "nano install /0/explorer.nano"),
            ("[y/N] ", ""),
            (PROMPT, "nano install /0/explorer.nano"),
            ("[y/N] ", "y"),
            (PROMPT, "nano run nano.explorer /0"),
            (PROMPT, "nano run nano.explorer"),
            ("explorer /> ", "cd 0"),
            ("explorer /0> ", "info note.txt"),
            ("explorer /0> ", "info none"),
            ("explorer /0> ", "exit"),
            (PROMPT, "exit"),
        ],
        &[
            "bad or missing signature",
            "files.read: read your files",
            "nothing was installed",
            "nano.explorer 1.0.0: installed",
            "note.txt  5\n",
            "nano.explorer: exit code 0",
            "/0/note.txt: file, 5 bytes",
            "/0/none: no such file or directory",
            "nano.explorer: exit code 0",
        ],
    )?;
    println!("ok {name}::app-reads-files-and-input");
    talk(
        &[
            (PROMPT, "nano install /0/notes.nano"),
            ("[y/N] ", "y"),
            (PROMPT, "nano run nano.notes /0/box/list buy bread"),
            (PROMPT, "nano run nano.notes /0/box/list and milk"),
            (PROMPT, "cat /0/box/list"),
            (PROMPT, "nano run nano.notes -d /0/box"),
            (PROMPT, "nano run nano.notes -d /0/box/list"),
            (PROMPT, "nano run nano.notes -d /0/box"),
            (PROMPT, "ls /0/box"),
            (PROMPT, "nano run nano.notes /0/N/etc/passwd oops"),
            (PROMPT, "exit"),
        ],
        &[
            "nano.notes 1.0.0: installed",
            "buy bread\nand milk\n",
            "nano.notes: exit code 0",
            "/0/box: directory not empty",
            "nano.notes: exit code 0",
            "/0/box: no such file or directory",
            "/0/N/etc/passwd: permission denied",
            "nano.notes: exit code 1",
        ],
    )?;
    println!("ok {name}::app-writes-files");
    session(
        &["nano install /0/deep.nano", "nano run nano.deep"],
        &[
            "data pages=512 stack levels=64",
            "image end=7 heap pages=16384 too much refused=true",
            "nano.deep: exit code 0",
        ],
    )?;
    println!("ok {name}::app-uses-more-than-a-megabyte");
    check(
        name,
        &boot,
        &disk,
        &[
            (PROMPT, "nano run nano.deep spin"),
            ("still running", "\x03"),
            (PROMPT, "exit"),
        ],
        &["still running", "^C", "nano.deep: killed"],
    )?;
    println!("ok {name}::app-runs-until-ctrl-c");
    // Las cuotas solo se aplican en x86-64, de momento.
    if name == "x86_64" {
        session(
            &[
                "mkdir -p /0/etc",
                "echo quota.nano.deep.memory = 8192 > /0/etc/security",
                "nano run nano.deep",
                "echo quota.nano.deep.cpu = 1 > /0/etc/security",
                "nano run nano.deep spin",
                "ausearch",
                "rm /0/etc/security",
            ],
            &[
                "image end=7 heap pages=0 too much refused=true",
                "nano.deep: exit code 0",
                "nano.deep: killed",
                "type=quota",
            ],
        )?;
        println!("ok {name}::app-stays-within-its-quota");
    }
    // Las aplicaciones solo tienen pantalla en x86-64, de momento.
    if name == "x86_64" {
        check(
            name,
            &boot,
            &disk,
            &[
                (PROMPT, "nano install /0/square.nano"),
                ("[y/N] ", "y"),
                (PROMPT, "nano run nano.square"),
                ("idle=true", "d"),
                ("square ", "s"),
                ("square ", "q"),
                (PROMPT, "nano run nano.square"),
                ("idle=true", "\x03"),
                (PROMPT, "echo back"),
                (PROMPT, "exit"),
            ],
            &[
                "use the whole screen",
                "slept=true idle=true",
                "square ",
                "square ",
                "nano.square: exit code 0",
                "^C",
                "nano.square: killed",
                "back",
            ],
        )?;
        println!("ok {name}::app-draws-and-reads-keys");
    }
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
