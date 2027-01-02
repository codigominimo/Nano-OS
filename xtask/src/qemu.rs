//! Lanza QEMU con firmware UEFI y captura la consola serie.

use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

pub struct Run {
    pub serial: String,
    pub exit_code: Option<i32>,
    /// Desde que se lanza QEMU hasta leer `NANO READY` (incluye el firmware).
    pub ready_after: Option<Duration>,
}

fn find_qemu() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("NANO_QEMU") {
        return Ok(path.into());
    }
    let name = format!("qemu-system-x86_64{}", env::consts::EXE_SUFFIX);
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .ok_or_else(|| "QEMU no está en PATH (o define NANO_QEMU)".into())
}

/// El QEMU de otra arquitectura, junto al de x86-64.
pub fn sibling(name: &str) -> Result<PathBuf, String> {
    let name = format!("{name}{}", env::consts::EXE_SUFFIX);
    let beside = find_qemu()?.with_file_name(&name);
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&name))
        .chain([beside])
        .find(|path| path.is_file())
        .ok_or_else(|| format!("no se encontró {name}"))
}

/// Arranca un kernel ELF directamente, sin firmware UEFI.
pub fn kernel(qemu: &str, args: &[&str], kernel: &Path, timeout: Duration) -> Result<Run, String> {
    let mut command = Command::new(sibling(qemu)?);
    command
        .args(args)
        .args(["-m", "256", "-display", "none"])
        .args(["-nic", "none", "-no-reboot", "-serial", "stdio"])
        .arg("-kernel")
        .arg(kernel);
    collect(command, timeout)
}

/// Una máquina `virt` que arranca con su firmware UEFI: código y variables,
/// que se copian porque el firmware escribe en ellas.
pub fn firmware(
    qemu: &str,
    args: &[&str],
    code: [&str; 2],
    steps: &[(&str, &str)],
    timeout: Duration,
) -> Result<Run, String> {
    let command = virt(qemu, args, code)?;
    if steps.is_empty() {
        collect(command, timeout)
    } else {
        dialogue(command, steps, true, timeout)
    }
}

/// Como [`serve`], en una máquina `virt`.
pub fn firmware_serve(
    qemu: &str,
    args: &[&str],
    code: [&str; 2],
    ready: &str,
    wanted: &[&str],
    timeout: Duration,
    client: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    converse_with(virt(qemu, args, code)?, ready, wanted, timeout, client)
}

fn virt(qemu: &str, args: &[&str], [code, vars]: [&str; 2]) -> Result<Command, String> {
    let program = sibling(qemu)?;
    let share = program.parent().unwrap_or(Path::new(".")).join("share");
    let copy = crate::root().join("build").join(vars);
    std::fs::copy(share.join(vars), &copy).map_err(|e| format!("{vars}: {e}"))?;
    let pflash = |unit: u8, path: &Path, extra: &str| {
        format!(
            "if=pflash,format=raw,unit={unit},file={}{extra}",
            path.display()
        )
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .args(["-m", "256", "-display", "none"])
        .args(["-nic", "none", "-no-reboot", "-serial", "stdio"])
        .args(["-drive", &pflash(0, &share.join(code), ",readonly=on")])
        .args(["-drive", &pflash(1, &copy, "")]);
    if !args.contains(&"-monitor") {
        command.args(["-monitor", "none"]);
    }
    Ok(command)
}
fn find_firmware(qemu: &Path) -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("NANO_OVMF") {
        return Ok(path.into());
    }
    let dir = qemu.parent().unwrap_or(Path::new("."));
    [
        dir.join("share/edk2-x86_64-code.fd"),
        dir.join("../share/qemu/edk2-x86_64-code.fd"),
        PathBuf::from("/usr/share/OVMF/OVMF_CODE.fd"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| "no se encontró el firmware UEFI; define NANO_OVMF".into())
}

fn command(iso: Option<&Path>, window: bool) -> Result<Command, String> {
    let qemu = find_qemu()?;
    let firmware = find_firmware(&qemu)?;
    let mut command = Command::new(qemu);
    command
        .args(["-machine", "q35", "-m", "256"])
        // RDRAND: sin aleatoriedad no hay TLS.
        .args(["-cpu", "qemu64,+rdrand"])
        .args(["-nic", "none", "-no-reboot", "-serial", "stdio"])
        .args(["-monitor", "none"])
        .arg("-drive")
        .arg(format!(
            "if=pflash,format=raw,unit=0,readonly=on,file={}",
            firmware.display()
        ));
    if !window {
        command.args(["-display", "none"]);
    }
    if let Some(iso) = iso {
        command.arg("-cdrom").arg(iso);
    }
    Ok(command)
}

/// Arranque interactivo: el sistema queda detenido tras `NANO READY`.
pub fn interactive(iso: &Path, extra: &[&str], window: bool) -> Result<(), String> {
    println!("Ctrl+C para cerrar QEMU.");
    command(Some(iso), window)?
        .args(extra)
        .status()
        .map(drop)
        .map_err(|e| format!("no se pudo lanzar QEMU: {e}"))
}

/// Arranca de los discos de `extra` y contesta por la consola hasta que QEMU
/// termine.
pub fn answer(extra: &[&str], steps: &[(&str, &str)], timeout: Duration) -> Result<Run, String> {
    dialogue(uefi(None, extra)?, steps, true, timeout)
}

/// Arranque interactivo desde los discos de `extra`, en este terminal.
pub fn console(extra: &[&str]) -> Result<(), String> {
    println!("`exit` apaga; Ctrl+C cierra QEMU.");
    uefi(None, extra)?
        .status()
        .map(drop)
        .map_err(|e| format!("no se pudo lanzar QEMU: {e}"))
}

type Lines = Receiver<(String, Instant)>;

/// PC con firmware UEFI, sin ventana y con dispositivo de salida.
fn uefi(iso: Option<&Path>, extra: &[&str]) -> Result<Command, String> {
    let mut command = command(iso, false)?;
    command
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .args(extra);
    Ok(command)
}

/// Lanza QEMU y entrega sus líneas según llegan.
fn spawn(mut command: Command) -> Result<(Child, Lines), String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("no se pudo lanzar QEMU: {e}"))?;

    let stdout = child.stdout.take().ok_or("sin salida de QEMU")?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line).into_owned();
            if sender.send((text, Instant::now())).is_err() {
                break;
            }
            line.clear();
        }
    });
    Ok((child, receiver))
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Sin `iso`, arranca de los discos que den los argumentos `extra`.
pub fn headless(iso: Option<&Path>, extra: &[&str], timeout: Duration) -> Result<Run, String> {
    collect(uefi(iso, extra)?, timeout)
}

fn collect(command: Command, timeout: Duration) -> Result<Run, String> {
    let start = Instant::now();
    let (mut child, receiver) = spawn(command)?;
    let (mut serial, mut ready_after) = (String::new(), None);
    loop {
        let left = timeout.saturating_sub(start.elapsed());
        match receiver.recv_timeout(left) {
            Ok((line, at)) => {
                if line.contains("NANO READY") {
                    ready_after = Some(at - start);
                }
                let mut line = line.into_bytes();
                plain(&mut line);
                serial.push_str(&String::from_utf8_lossy(&line));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                stop(&mut child);
                return Err(format!("QEMU superó {timeout:?}. Salida:\n{serial}"));
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    Ok(Run {
        serial,
        exit_code: status.code(),
        ready_after,
    })
}

/// Mantiene un diálogo por la consola serie: cada paso espera su pregunta (que
/// no acaba en salto de línea) y escribe la respuesta. Con `exits`, espera a que
/// QEMU termine; si no, lo apaga.
pub fn converse(
    iso: &Path,
    extra: &[&str],
    steps: &[(&str, &str)],
    exits: bool,
    timeout: Duration,
) -> Result<Run, String> {
    dialogue(uefi(Some(iso), extra)?, steps, exits, timeout)
}

/// Quita los colores ANSI de lo recibido; una secuencia a medias se queda.
fn plain(output: &mut Vec<u8>) {
    let mut at = 0;
    while at < output.len() {
        if output[at..].starts_with(b"\x1b[") {
            let digits = output[at + 2..]
                .iter()
                .take_while(|b| b.is_ascii_digit() || **b == b';')
                .count();
            if output.get(at + 2 + digits) == Some(&b'm') {
                output.drain(at..at + digits + 3);
                continue;
            }
        }
        at += 1;
    }
}

fn dialogue(
    mut command: Command,
    steps: &[(&str, &str)],
    exits: bool,
    timeout: Duration,
) -> Result<Run, String> {
    let start = Instant::now();
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("no se pudo lanzar QEMU: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("sin entrada de QEMU")?;
    let mut stdout = child.stdout.take().ok_or("sin salida de QEMU")?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0; 512];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 || sender.send(chunk[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let mut output = Vec::new();
    let mut from = 0;
    let receive = |output: &mut Vec<u8>| {
        receiver
            .recv_timeout(timeout.saturating_sub(start.elapsed()))
            .map(|chunk| {
                output.extend(chunk);
                plain(output);
            })
    };
    let mut talk = || -> Result<(), String> {
        for (question, reply) in steps {
            loop {
                let at = output[from..]
                    .windows(question.len())
                    .position(|w| w == question.as_bytes());
                if let Some(at) = at {
                    from += at + question.len();
                    break;
                }
                receive(&mut output).map_err(|_| format!("no preguntó `{question}`"))?;
            }
            // A ritmo de teclado: el puerto serie solo guarda 16 bytes y el
            // kernel lo vacía en cada tic.
            for byte in format!("{reply}\n").bytes() {
                stdin
                    .write_all(&[byte])
                    .and_then(|()| stdin.flush())
                    .map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(12));
            }
        }
        if !exits {
            return Ok(());
        }
        loop {
            match receive(&mut output) {
                Ok(()) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(_) => return Err("QEMU no terminó".into()),
            }
        }
    };
    let result = talk();
    if result.is_err() || !exits {
        stop(&mut child);
    }
    let serial = String::from_utf8_lossy(&output).into_owned();
    result.map_err(|e| format!("{e}. Salida:\n{serial}"))?;
    let status = child.wait().map_err(|e| e.to_string())?;
    Ok(Run {
        serial,
        exit_code: status.code(),
        ready_after: None,
    })
}

/// Para un sistema que no termina: espera la línea `ready`, ejecuta `client`,
/// espera las líneas `wanted` y apaga. Devuelve la consola.
pub fn serve(
    iso: Option<&Path>,
    extra: &[&str],
    ready: &str,
    wanted: &[&str],
    timeout: Duration,
    client: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    converse_with(uefi(iso, extra)?, ready, wanted, timeout, client)
}

fn converse_with(
    command: Command,
    ready: &str,
    wanted: &[&str],
    timeout: Duration,
    client: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let start = Instant::now();
    let (mut child, receiver) = spawn(command)?;
    let mut serial = String::new();
    let wait_for = |serial: &mut String, markers: &[&str]| {
        while !markers.iter().all(|m| serial.contains(m)) {
            let left = timeout.saturating_sub(start.elapsed());
            match receiver.recv_timeout(left) {
                Ok((line, _)) => serial.push_str(&line),
                Err(_) => return Err(format!("sin {markers:?}. Salida:\n{serial}")),
            }
        }
        Ok(())
    };
    let result = wait_for(&mut serial, &[ready])
        .and_then(|()| client().map_err(|e| format!("{e}\n{serial}")))
        .and_then(|()| wait_for(&mut serial, wanted));
    stop(&mut child);
    result.map(|()| serial)
}
