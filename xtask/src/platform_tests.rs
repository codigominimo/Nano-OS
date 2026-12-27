//! Lo de la placa: reloj, botón de encendido y watchdog.

use crate::{Media, TIMEOUT, build_media, compile_program, qemu, sign};
use std::io::Write;
use std::net::TcpStream;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

/// Puerto del monitor de QEMU, para pulsar el botón.
const MONITOR: u16 = 18_766;

const HARDWARE: [&str; 8] = [
    "-netdev",
    "user,id=n0",
    "-device",
    "virtio-net-pci,netdev=n0",
    "-device",
    "i6300esb",
    "-rtc",
    "base=2030-01-02T03:04:05",
];

/// Una ISO que ejecuta el servidor, que se queda esperando.
fn medium(name: &str, feature: Option<&str>) -> Result<PathBuf, String> {
    let package = sign::package(&sign::key()?, "httpd", &compile_program("httpd")?);
    let media = Media {
        initrd: None,
        packages: Some(package),
        install: None,
        remove: None,
        setup: None,
        model: None,
    };
    Ok(build_media(name, feature, media)?.iso)
}

pub fn run() -> Result<(), String> {
    let monitor = format!("socket,id=m,host=127.0.0.1,port={MONITOR},server=on,wait=off");
    let mut extra = HARDWARE.to_vec();
    extra.extend(["-chardev", &monitor, "-mon", "chardev=m"]);
    let serial = qemu::serve(
        Some(&medium("nano-platform", None)?),
        &extra,
        "NANO process.spawn",
        &["NANO poweroff reason=button"],
        TIMEOUT,
        || {
            // Más de lo que tarda el watchdog: si no se alimentara, no seguiría.
            thread::sleep(Duration::from_secs(30));
            TcpStream::connect(("127.0.0.1", MONITOR))
                .and_then(|mut stream| {
                    stream.write_all(b"system_powerdown\n")?;
                    // Que el monitor lea la orden antes de cerrar.
                    thread::sleep(Duration::from_secs(1));
                    Ok(())
                })
                .map_err(|e| format!("monitor de QEMU: {e}"))
        },
    )?;
    for (name, line) in [
        ("clock", "NANO time=2030-01-02T03:04:"),
        ("watchdog-fed", "NANO module.i6300esb=active devices=1"),
        ("power-button", "NANO poweroff reason=button"),
    ] {
        if !serial.contains(line) {
            return Err(format!("{name}: falta `{line}`:\n{serial}"));
        }
        println!("ok platform::{name}");
    }

    // Colgado, QEMU debe reiniciar: con `-no-reboot`, termina.
    let hung = medium("nano-platform-hang", Some("selftest-hang"))?;
    let run = qemu::headless(Some(&hung), &HARDWARE, TIMEOUT)?;
    if run.exit_code != Some(0) || !run.serial.contains("NANO module.i6300esb=active") {
        return Err(format!(
            "watchdog-resets: salida {:?}:\n{}",
            run.exit_code, run.serial
        ));
    }
    println!("ok platform::watchdog-resets");
    Ok(())
}
