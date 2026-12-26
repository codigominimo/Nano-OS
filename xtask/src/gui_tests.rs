//! Escritorio: se instala, se maneja con el teclado y el ratón de QEMU y cada
//! captura de pantalla debe coincidir punto por punto con el modelo.

use crate::install_tests::{blank_disk, disk_args};
use crate::net_tests::free_port;
use crate::setup_tests::{NETWORK, host, medium};
use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, bundle, expect, png, qemu, repo, root};
use nano_abi::input::Event;
use nano_gui::{Desktop, ESCAPE, TITLE_HEIGHT, WINDOW_WIDTH};
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

/// Consola de QEMU (HMP) por un puerto local.
struct Monitor {
    stream: TcpStream,
    dump: PathBuf,
}

struct Image {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

fn ppm(data: &[u8]) -> Option<Image> {
    let mut fields = data.splitn(4, |&b| b == b'\n');
    if fields.next()? != b"P6" {
        return None;
    }
    let size = std::str::from_utf8(fields.next()?).ok()?;
    let (width, height) = size.split_once(' ')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    let (_, rgb) = (fields.next()?, fields.next()?);
    (rgb.len() == width * height * 3).then(|| Image {
        width,
        height,
        rgb: rgb.to_vec(),
    })
}

impl Monitor {
    fn connect(port: u16) -> Result<Self, String> {
        let stream =
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|e| format!("monitor: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        let mut monitor = Self {
            stream,
            dump: root().join("build/screen.ppm"),
        };
        monitor.prompt()?;
        Ok(monitor)
    }

    fn prompt(&mut self) -> Result<(), String> {
        let mut seen = Vec::new();
        let mut chunk = [0; 256];
        while !seen.ends_with(b"(qemu) ") {
            let n = self.stream.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("el monitor se cerró".into());
            }
            seen.extend_from_slice(&chunk[..n]);
        }
        Ok(())
    }

    fn command(&mut self, text: &str) -> Result<(), String> {
        writeln!(self.stream, "{text}").map_err(|e| e.to_string())?;
        self.prompt()?;
        // Que el sistema lo recoja antes de la orden siguiente.
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn screen(&mut self) -> Result<Image, String> {
        let _ = fs::remove_file(&self.dump);
        let path = self.dump.display().to_string().replace('\\', "/");
        self.command(&format!("screendump \"{path}\""))?;
        let data = fs::read(&self.dump).map_err(|e| format!("captura: {e}"))?;
        ppm(&data).ok_or_else(|| "captura no válida".into())
    }

    /// Espera a que la pantalla sea exactamente la del modelo.
    fn shows(&mut self, desktop: &Desktop, step: &str) -> Result<Image, String> {
        let start = Instant::now();
        loop {
            let image = self.screen()?;
            let wrong = image
                .rgb
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
                .filter(|(i, pixel)| {
                    let (x, y) = ((i % image.width) as i32, (i / image.width) as i32);
                    let [_, r, g, b] = desktop.color(x, y).to_be_bytes();
                    **pixel != [r, g, b]
                })
                .count();
            if wrong == 0 {
                return Ok(image);
            }
            if start.elapsed() > Duration::from_secs(20) {
                save("desktop-failed", &image)?;
                return Err(format!("{step}: {wrong} puntos distintos del modelo"));
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    /// Mueve el ratón en pasos que caben en un paquete PS/2.
    fn move_to(
        &mut self,
        desktop: &mut Desktop,
        x: i32,
        y: i32,
        buttons: u8,
    ) -> Result<(), String> {
        while desktop.cursor != (x, y) {
            let dx = (x - desktop.cursor.0).clamp(-100, 100);
            let dy = (y - desktop.cursor.1).clamp(-100, 100);
            self.command(&format!("mouse_move {dx} {dy}"))?;
            desktop.handle(Event::Mouse {
                dx: dx as i16,
                dy: dy as i16,
                buttons,
            });
        }
        Ok(())
    }

    fn button(&mut self, desktop: &mut Desktop, buttons: u8) -> Result<(), String> {
        self.command(&format!("mouse_button {buttons}"))?;
        desktop.handle(Event::Mouse {
            dx: 0,
            dy: 0,
            buttons,
        });
        Ok(())
    }
}

/// Guarda la captura a mitad de tamaño en `build/`.
fn save(name: &str, image: &Image) -> Result<(), String> {
    let (width, height) = (image.width / 2, image.height / 2);
    let mut half = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let at = (2 * y * image.width + 2 * x) * 3;
            half.extend_from_slice(&image.rgb[at..at + 3]);
        }
    }
    let path = root().join(format!("build/{name}.png"));
    fs::write(&path, png::encode(width, height, &half)).map_err(|e| e.to_string())
}

fn drive(port: u16) -> Result<(), String> {
    let mut monitor = Monitor::connect(port)?;
    let first = monitor.screen()?;
    let mut desktop = Desktop::new(first.width as i32, first.height as i32);
    monitor.shows(&desktop, "inicio")?;

    for (key, ascii) in [
        ("h", b'h'),
        ("o", b'o'),
        ("l", b'l'),
        ("a", b'a'),
        ("x", b'x'),
        ("backspace", 8),
    ] {
        monitor.command(&format!("sendkey {key}"))?;
        desktop.handle(Event::Key(ascii));
    }
    monitor.shows(&desktop, "teclado")?;

    let (x, y) = desktop.window.ok_or("sin ventana")?;
    monitor.move_to(&mut desktop, x + 50, y + TITLE_HEIGHT / 2, 0)?;
    monitor.shows(&desktop, "ratón")?;
    monitor.button(&mut desktop, 1)?;
    monitor.move_to(&mut desktop, x - 90, y + 180, 1)?;
    monitor.button(&mut desktop, 0)?;
    save("desktop", &monitor.shows(&desktop, "arrastre")?)?;

    let (x, y) = desktop.window.ok_or("sin ventana")?;
    monitor.move_to(&mut desktop, x + WINDOW_WIDTH - 12, y + 12, 0)?;
    monitor.button(&mut desktop, 1)?;
    monitor.button(&mut desktop, 0)?;
    if desktop.window.is_some() {
        return Err("el modelo no cerró la ventana".into());
    }
    monitor.shows(&desktop, "cierre")?;

    monitor.command("sendkey esc")?;
    desktop.handle(Event::Key(ESCAPE));
    Ok(())
}

pub fn run() -> Result<(), String> {
    let media = Media {
        initrd: None,
        packages: Some(bundle(&["logger", "desktop"])?),
        install: Some("desktop"),
        remove: None,
        setup: None,
        model: None,
    };
    let installer = build_media("nano-install-desktop", None, media)?.iso;
    let disk = blank_disk("disk-desktop.img")?;
    let args = disk_args(&disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = qemu::headless(Some(&installer), &extra, TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, &["NANO install=ok disk=0"])?;
    println!("ok gui::installs-the-desktop");

    // Primero con el teclado y el ratón PS/2 y después con los USB.
    let usb = [
        "-device",
        "qemu-xhci,id=xhci",
        "-device",
        "usb-hub,bus=xhci.0,port=1",
        // Uno detrás del concentrador y otro directo.
        "-device",
        "usb-kbd,bus=xhci.0,port=1.1",
        "-device",
        "usb-mouse,bus=xhci.0,port=2",
    ];
    for (name, devices, loaded) in [
        ("window-keyboard-and-mouse", &[][..], "NANO modules"),
        ("usb-keyboard-and-mouse", &usb[..], "NANO usb.hid=mouse"),
    ] {
        let port = free_port()?;
        let monitor = [
            "-chardev".into(),
            format!("socket,id=mon0,host=127.0.0.1,port={port},server=on,wait=off"),
            "-mon".into(),
            "chardev=mon0".into(),
        ];
        let args = [&args[..], &monitor].concat();
        let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
        extra.extend(devices);
        qemu::serve(
            None,
            &extra,
            "escritorio listo",
            &[
                loaded,
                "logger escritorio abierto",
                "name=desktop texto hola",
                "name=desktop ventana movida ",
                "name=desktop ventana cerrada",
                "name=desktop escritorio cerrado",
                "NANO processes.leaked_bytes=0",
                "NANO READY",
            ],
            TIMEOUT,
            || drive(port),
        )?;
        println!("ok gui::{name}");
    }
    usb_installer()
}

/// El instalador se contesta desde un teclado USB, sin usar el puerto serie.
fn usb_installer() -> Result<(), String> {
    let log = repo::Log::default();
    let repository = repo::serve(repo::generate()?, std::net::Ipv4Addr::LOCALHOST, 0, log)?;
    let iso = medium("nano-setup-test", host(repository), None)?;
    let disk = blank_disk("disk-usb.img")?;
    let port = free_port()?;
    let mut args: Vec<String> = disk_args(&disk, "").into();
    args.extend([
        "-chardev".into(),
        format!("socket,id=mon0,host=127.0.0.1,port={port},server=on,wait=off"),
        "-mon".into(),
        "chardev=mon0".into(),
    ]);
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    extra.extend(NETWORK);
    extra.extend(["-device", "qemu-xhci", "-device", "usb-kbd"]);
    // La pregunta no acaba en salto de línea: se espera la línea anterior.
    let serial = qemu::serve(
        Some(&iso),
        &extra,
        "NANO usb.hid=keyboard",
        &["Disco de destino"],
        TIMEOUT,
        || {
            let mut monitor = Monitor::connect(port)?;
            thread::sleep(Duration::from_secs(5));
            // Las mayúsculas se escriben y se borran antes de contestar.
            // Y dos signos de la distribución española.
            let shifted = [
                "shift-x",
                "shift-q",
                "backspace",
                "backspace",
                "shift-7",
                "alt_r-2",
                "backspace",
                "backspace",
            ];
            for key in shifted
                .into_iter()
                .chain(["s", "e", "r", "v", "e", "r", "ret"])
            {
                monitor.command(&format!("sendkey {key}"))?;
            }
            // La pregunta siguiente solo se ve al completar la línea.
            monitor.command("sendkey ret")?;
            Ok(())
        },
    )?;
    if !serial.contains("XQ") || !serial.contains("/@") {
        return Err(format!("sin mayúsculas o signos en el eco:\n{serial}"));
    }
    println!("ok gui::installer-answers-from-usb");
    Ok(())
}
