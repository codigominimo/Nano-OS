//! Escritorio: se instala, se maneja con el teclado y el ratón de QEMU y cada
//! captura de pantalla debe coincidir punto por punto con el modelo.

use crate::install_tests::{blank_disk, disk_args};
use crate::net_tests::free_port;
use crate::setup_tests::{NETWORK, host, medium};
use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, bundle, expect, png, qemu, repo, root};
use nano_abi::input::Event;
use nano_gui::{Desktop, ESCAPE, TITLE_HEIGHT, Window};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

/// Consola de QEMU (HMP) por un puerto local.
pub(crate) struct Monitor {
    stream: TcpStream,
    dump: PathBuf,
    /// Con un puntero absoluto, las órdenes van por QMP.
    absolute: Option<Qmp>,
}

/// Protocolo de máquina de QEMU: el monitor de texto no mueve punteros absolutos.
struct Qmp(BufReader<TcpStream>);

impl Qmp {
    pub(crate) fn connect(port: u16) -> Result<Self, String> {
        let stream =
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|e| format!("qmp: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        let mut qmp = Self(BufReader::new(stream));
        qmp.answer("QMP")?;
        qmp.send(r#"{"execute":"qmp_capabilities"}"#)?;
        Ok(qmp)
    }

    /// Lee hasta la línea que lleva `wanted`; entre medias llegan avisos.
    fn answer(&mut self, wanted: &str) -> Result<(), String> {
        let mut line = String::new();
        while !line.contains(wanted) {
            if line.contains("\"error\"") {
                return Err(format!("qmp: {line}"));
            }
            line.clear();
            if self.0.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                return Err("qmp cerrado".into());
            }
        }
        Ok(())
    }

    fn send(&mut self, command: &str) -> Result<(), String> {
        writeln!(self.0.get_mut(), "{command}").map_err(|e| e.to_string())?;
        self.answer("\"return\"")?;
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn events(&mut self, events: &str) -> Result<(), String> {
        self.send(&format!(
            r#"{{"execute":"input-send-event","arguments":{{"events":[{events}]}}}}"#
        ))
    }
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
    pub(crate) fn connect(port: u16) -> Result<Self, String> {
        let stream =
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|e| format!("monitor: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        let mut monitor = Self {
            stream,
            dump: root().join("build/screen.ppm"),
            absolute: None,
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

    pub(crate) fn command(&mut self, text: &str) -> Result<(), String> {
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

    fn click(&mut self, desktop: &mut Desktop, (x, y): (i32, i32)) -> Result<(), String> {
        self.move_to(desktop, x, y, 0)?;
        self.button(desktop, 1)?;
        self.button(desktop, 0)
    }

    /// Mueve el ratón en pasos que caben en un paquete PS/2.
    fn move_to(
        &mut self,
        desktop: &mut Desktop,
        x: i32,
        y: i32,
        buttons: u8,
    ) -> Result<(), String> {
        if let Some(qmp) = &mut self.absolute {
            // El menor valor del eje que cae en ese punto.
            let value = |at: i32, size: i32| {
                (i64::from(at) * 0x7FFF + i64::from(size - 2)).div_euclid(i64::from(size - 1))
                    as u16
            };
            let (vx, vy) = (value(x, desktop.width), value(y, desktop.height));
            qmp.events(&format!(
                r#"{{"type":"abs","data":{{"axis":"x","value":{vx}}}}},{{"type":"abs","data":{{"axis":"y","value":{vy}}}}}"#
            ))?;
            desktop.handle(Event::Pointer {
                x: vx,
                y: vy,
                buttons,
            });
            return Ok(());
        }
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
        if let Some(qmp) = &mut self.absolute {
            let down = buttons != 0;
            qmp.events(&format!(
                r#"{{"type":"btn","data":{{"button":"left","down":{down}}}}}"#
            ))?;
        } else {
            self.command(&format!("mouse_button {buttons}"))?;
        }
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

pub fn drive(port: u16, absolute: Option<u16>) -> Result<(), String> {
    let mut monitor = Monitor::connect(port)?;
    monitor.absolute = absolute.map(Qmp::connect).transpose()?;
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

    let (x, y) = desktop.window(Window::Notes).ok_or("sin ventana")?;
    monitor.move_to(&mut desktop, x + 50, y + TITLE_HEIGHT / 2, 0)?;
    monitor.shows(&desktop, "ratón")?;
    monitor.button(&mut desktop, 1)?;
    monitor.move_to(&mut desktop, x - 90, y + 180, 1)?;
    monitor.button(&mut desktop, 0)?;
    save("desktop", &monitor.shows(&desktop, "arrastre")?)?;

    let close = desktop.close_button(Window::Notes).ok_or("sin ventana")?;
    monitor.click(&mut desktop, close)?;
    if desktop.window(Window::Notes).is_some() {
        return Err("el modelo no cerró la ventana".into());
    }
    monitor.shows(&desktop, "cierre")?;

    // El lanzador abre el terminal, que contesta el kernel.
    let button = desktop.launcher(Window::Terminal);
    monitor.click(&mut desktop, button)?;
    for key in ["h", "e", "l", "p", "ret"] {
        monitor.command(&format!("sendkey {key}"))?;
    }
    for key in *b"help\n" {
        desktop.handle(Event::Key(key));
    }
    let mut answer = String::new();
    nano_kernel::shell::parse(b"help", &mut answer);
    desktop.output(answer.as_bytes());
    save("desktop-terminal", &monitor.shows(&desktop, "terminal")?)?;

    let button = desktop.launcher(Window::Info);
    monitor.click(&mut desktop, button)?;
    monitor.shows(&desktop, "información")?;
    monitor.command("sendkey esc")?;
    desktop.handle(Event::Key(ESCAPE));
    // Al cerrarse el escritorio queda la consola, con el mismo teclado.
    thread::sleep(Duration::from_secs(2));
    for key in ["e", "x", "i", "t", "ret"] {
        monitor.command(&format!("sendkey {key}"))?;
    }
    Ok(())
}

pub fn run() -> Result<(), String> {
    let media = Media {
        live: None,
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
    let virtio = [
        "-device",
        "virtio-keyboard-pci",
        "-device",
        "virtio-mouse-pci",
    ];
    let virtio_tablet = [
        "-device",
        "virtio-keyboard-pci",
        "-device",
        "virtio-tablet-pci",
    ];
    let usb_tablet = ["-device", "qemu-xhci", "-device", "usb-tablet"];
    // Sin VGA el firmware no deja pantalla lineal: la pone el controlador.
    let virtio_gpu = [
        "-vga",
        "none",
        "-device",
        "virtio-gpu-pci,xres=1280,yres=800",
    ];
    // El ratón de VMware acapara botones y posición: solo se deja en su caso.
    for (name, devices, loaded, absolute) in [
        ("window-keyboard-and-mouse", &[][..], "NANO modules", false),
        (
            "usb-keyboard-and-mouse",
            &usb[..],
            "NANO usb.hid=mouse",
            false,
        ),
        (
            "virtio-keyboard-and-mouse",
            &virtio[..],
            "NANO module.virtio-input=active devices=2",
            false,
        ),
        (
            "virtio-tablet",
            &virtio_tablet[..],
            "NANO module.virtio-input=active devices=2",
            true,
        ),
        ("usb-tablet", &usb_tablet[..], "NANO usb.hid=tablet", true),
        ("vmware-mouse", &[][..], "NANO input.vmmouse", true),
        (
            "virtio-gpu",
            &virtio_gpu[..],
            "NANO screen=virtio-gpu 1280x800",
            false,
        ),
    ] {
        let port = free_port()?;
        let monitor = [
            "-chardev".into(),
            format!("socket,id=mon0,host=127.0.0.1,port={port},server=on,wait=off"),
            "-mon".into(),
            "chardev=mon0".into(),
        ];
        let qmp = free_port()?;
        let mut args = [&args[..], &monitor].concat();
        args.extend([
            "-chardev".into(),
            format!("socket,id=qmp0,host=127.0.0.1,port={qmp},server=on,wait=off"),
            "-mon".into(),
            "chardev=qmp0,mode=control".into(),
        ]);
        if name != "vmware-mouse" {
            args.extend(["-machine".into(), "vmport=off".into()]);
        }
        let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
        extra.extend(devices);
        qemu::serve(
            None,
            &extra,
            "desktop ready",
            &[
                loaded,
                "logger desktop opened",
                "name=desktop text hola",
                "name=desktop window moved ",
                "name=desktop window closed",
                "name=desktop desktop closed",
                "NANO shell=ready",
                "NANO processes.leaked_bytes=0",
                "NANO READY",
            ],
            TIMEOUT,
            || drive(port, absolute.then_some(qmp)),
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
        &["Target disk"],
        TIMEOUT,
        || {
            let mut monitor = Monitor::connect(port)?;
            thread::sleep(Duration::from_secs(5));
            // Las mayúsculas se escriben y se borran antes de contestar.
            // Y dos signos de la distribución estadounidense.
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
    if !serial.contains("XQ") || !serial.contains("&2") {
        return Err(format!("sin mayúsculas o signos en el eco:\n{serial}"));
    }
    println!("ok gui::installer-answers-from-usb");
    Ok(())
}
