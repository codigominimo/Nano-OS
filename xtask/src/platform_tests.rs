//! Lo de la placa: reloj, botón de encendido y watchdog.

use crate::{Media, TIMEOUT, build_media, compile_program, qemu, root, sign};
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
        live: None,
        initrd: None,
        packages: Some(package),
        install: None,
        remove: None,
        setup: None,
        model: None,
    };
    Ok(build_media(name, feature, media)?.iso)
}

/// Cabecera ACPI con suma cero, el identificador y un recurso I2C.
fn i2c_table() -> Vec<u8> {
    let mut table = b"SSDT\0\0\0\0\x02\0NANOOSI2CHID\0\x01\0\0\0NANO\x01\0\0\0".to_vec();
    // Un controlador I2C de Intel con un panel táctil HID colgando.
    fn device(content: &[u8]) -> Vec<u8> {
        let length = content.len() + 2;
        let mut out = vec![
            0x5B,
            0x82,
            0x40 | (length & 0x0F) as u8,
            (length >> 4) as u8,
        ];
        out.extend(content);
        out
    }
    let source = b"\\_SB.I2C1\0";
    let mut resource = vec![0x8E, 15 + source.len() as u8, 0, 2, 0, 1, 2, 0, 0, 1, 6, 0];
    resource.extend([0x80, 0x1A, 0x06, 0, 0x2C, 0]);
    resource.extend(source);
    resource.extend([0x79, 0]);
    let mut panel = b"TPD0\x08_HID\x0dFTSC1000\0\x08_CID\x0dPNP0C50\0\x08_CRS\x11".to_vec();
    panel.extend([resource.len() as u8 + 3, 0x0A, resource.len() as u8]);
    panel.extend(resource);
    let mut bus = b"I2C1\x08_HID\x0d808622C1\0".to_vec();
    bus.extend(device(&panel));
    table.extend(device(&bus));
    let length = table.len() as u32;
    table[4..8].copy_from_slice(&length.to_le_bytes());
    let sum = table.iter().fold(0_u8, |sum, &b| sum.wrapping_add(b));
    table[9] = 0_u8.wrapping_sub(sum);
    table
}

pub fn run() -> Result<(), String> {
    let monitor = format!("socket,id=m,host=127.0.0.1,port={MONITOR},server=on,wait=off");
    let mut extra = HARDWARE.to_vec();
    extra.extend(["-chardev", &monitor, "-mon", "chardev=m"]);
    // Lo que suene queda grabado en un WAV.
    let recording = root().join("build").join("hda.wav");
    let audio = format!("wav,id=a0,path={}", recording.display());
    // Una SSDT que declara un panel táctil I2C en la dirección 0x2c.
    let table = root().join("build").join("i2c-hid.aml");
    std::fs::write(&table, i2c_table()).map_err(|e| e.to_string())?;
    // Relativa: QEMU separa la lista de archivos por `:`.
    let table = "file=build/i2c-hid.aml";
    extra.extend(["-acpitable", table]);
    extra.extend(["-audiodev", &audio, "-device", "intel-hda"]);
    extra.extend(["-device", "hda-output,audiodev=a0"]);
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
        ("i2c-controller", "NANO acpi.controller=I2C1 id=808622C1"),
        (
            "i2c-hid-detected",
            "NANO acpi.i2c=0x2c id=FTSC1000 hid=true speed=400000",
        ),
        ("clock", "NANO time=2030-01-02T03:04:"),
        ("watchdog-fed", "NANO module.i6300esb=active devices=1"),
        ("power-button", "NANO poweroff reason=button"),
    ] {
        if !serial.contains(line) {
            return Err(format!("{name}: falta `{line}`:\n{serial}"));
        }
        println!("ok platform::{name}");
    }

    if !serial.contains("NANO module.hda=active devices=1") {
        return Err(format!("sound: el controlador no arrancó:\n{serial}"));
    }
    let wav = std::fs::read(&recording).map_err(|e| format!("sound: {e}"))?;
    // Tras la cabecera de 44 bytes, algo que no sea silencio.
    if !wav.iter().skip(44).any(|&byte| byte != 0) {
        return Err(format!("sound: {} bytes, todo silencio", wav.len()));
    }
    println!("ok platform::sound");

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
