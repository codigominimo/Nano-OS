//! Tareas de desarrollo: `cargo xtask <build|run|boot|repo|demo|test|console|measure|installer|serve|desktop|ai|app|virt|nics|disks|irqs|iso>`.

mod ai_tests;
mod app_tests;
mod apps;
mod gui_tests;
mod image;
mod install_tests;
mod net_tests;
mod pe;
mod platform_tests;
mod png;
mod qemu;
mod repo;
mod setup_tests;
mod sign;
mod tls;
mod virt;

use std::env;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

const TARGET: &str = "x86_64-pc-windows-msvc";
const TIMEOUT: Duration = Duration::from_secs(90);
// Códigos de salida de `isa-debug-exit`: (valor << 1) | 1.
const QEMU_SUCCESS: i32 = 33;
const QEMU_FAILURE: i32 = 35;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask vive dentro del workspace")
        .to_path_buf()
}

fn cargo(args: &[&str]) -> Result<(), String> {
    cargo_env(args, &[])
}

/// Configuración de Cargo que quita de los binarios las rutas de quien compila
/// (su usuario va en ellas). Se suma a las opciones de `.cargo/config.toml`.
fn private_paths() -> String {
    let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"));
    let cargo_home = env::var_os("CARGO_HOME");
    // Gana el último que coincide: del más general al más concreto.
    let flags: Vec<String> = [
        (home.map(PathBuf::from), "home"),
        (cargo_home.map(PathBuf::from), "cargo"),
        (Some(root()), "nano-os"),
    ]
    .into_iter()
    .filter_map(|(path, name)| Some(format!("'--remap-path-prefix={}={name}'", path?.display())))
    .collect();
    format!("target.'cfg(all())'.rustflags=[{}]", flags.join(","))
}

/// Como `cargo`, con más variables de entorno.
fn cargo_env(args: &[&str], extra: &[(&str, &std::ffi::OsStr)]) -> Result<(), String> {
    let status = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["--config", &private_paths()])
        .args(args)
        .env("NANO_PUBLIC_KEY", sign::public_hex(&sign::key()?))
        .env("NANO_REPO_KEY", tls::public_hex()?)
        .envs(extra.iter().copied())
        .current_dir(root())
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("falló `cargo {}`", args.join(" ")))
}

/// Programas del initrd normal: un servidor, un intruso y un cliente.
const PROGRAMS: [&str; 3] = ["echo", "reader", "client"];

enum Initrd<'a> {
    Programs(&'a [&'a str]),
    Damaged,
    Absent,
}

/// Lo que lleva un medio de arranque además del kernel.
struct Media<'a> {
    /// Perfil que el medio arranca tal cual, en la consola y sin instalar.
    live: Option<&'a str>,
    initrd: Option<Vec<u8>>,
    packages: Option<Vec<u8>>,
    /// Macromódulos (o `*`): el arranque instala en un disco vacío.
    install: Option<&'a str>,
    /// Macromódulo que quitar del disco instalado.
    remove: Option<&'a str>,
    model: Option<Vec<u8>>,
    /// Repositorio dirección:puerto: el arranque abre el instalador.
    setup: Option<String>,
}

struct Artifacts {
    initrd_bytes: usize,
    efi_bytes: usize,
    iso_bytes: usize,
    iso: PathBuf,
}

/// Construye un ejecutable para la máquina y devuelve sus bytes.
fn compile(package: &str, extra: &[&str], binary: &str) -> Result<Vec<u8>, String> {
    let mut args = vec![
        "rustc",
        "--package",
        package,
        "--release",
        "--target",
        TARGET,
    ];
    args.extend(extra);
    args.extend(["--", "-Clinker=rust-lld"]);
    cargo(&args)?;

    let target = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"));
    let path = target.join(TARGET).join(format!("release/{binary}.exe"));
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn compile_program(name: &str) -> Result<Vec<u8>, String> {
    compile("nano-user", &["--bin", name], name)
}

/// Un programa como ELF para `aarch64` o `riscv64`.
fn compile_elf_program(name: &str, arch: &str) -> Result<Vec<u8>, String> {
    let target = match arch {
        "aarch64" => "aarch64-unknown-none-softfloat",
        _ => "riscv64imac-unknown-none-elf",
    };
    cargo(&[
        "rustc",
        "--package",
        "nano-user",
        "--bin",
        name,
        "--release",
        "--target",
        target,
    ])?;
    let directory = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"));
    let path = directory.join(target).join("release").join(name);
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn build(name: &str, feature: Option<&str>, initrd: Initrd) -> Result<Artifacts, String> {
    let initrd = match initrd {
        Initrd::Programs(programs) => {
            let mut files = Vec::new();
            for &program in programs {
                files.push((program, compile_program(program)?));
            }
            Some(image::initrd(&files))
        }
        Initrd::Damaged => Some(b"NANOIRD0 esto no es un initrd".to_vec()),
        Initrd::Absent => None,
    };
    let media = Media {
        live: None,
        initrd,
        packages: None,
        install: None,
        remove: None,
        model: None,
        setup: None,
    };
    build_media(name, feature, media)
}

/// Controladores que se distribuyen como paquete, firmados.
fn drivers() -> Result<Vec<u8>, String> {
    let key = sign::key()?;
    let mut bundle = Vec::new();
    for (name, version) in repo::packaged_drivers()? {
        let data = compile_driver(name)?;
        bundle.extend(sign::driver(&key, name, version, &data));
    }
    bundle.extend(repo::firmware()?);
    Ok(bundle)
}

fn compile_driver(name: &str) -> Result<Vec<u8>, String> {
    compile(&format!("nano-drv-{name}"), &["--bin", name], name)
}

/// Un controlador como ELF reubicable para `arm64` o `riscv64`.
fn compile_elf_driver(name: &str, arch: &str) -> Result<Vec<u8>, String> {
    let target = match arch {
        "aarch64" => "aarch64-unknown-none-softfloat",
        _ => "riscv64imac-unknown-none-elf",
    };
    let package = format!("nano-drv-{name}");
    cargo(&[
        "rustc",
        "--package",
        &package,
        "--release",
        "--target",
        target,
        "--",
        "-Crelocation-model=pie",
    ])?;
    let directory = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"));
    let path = directory.join(target).join("release").join(name);
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Lote de paquetes firmados.
fn bundle(programs: &[&str]) -> Result<Vec<u8>, String> {
    let key = sign::key()?;
    let mut bundle = Vec::new();
    for name in programs {
        bundle.extend(sign::package(&key, name, &compile_program(name)?));
    }
    Ok(bundle)
}

fn build_media(name: &str, feature: Option<&str>, media: Media) -> Result<Artifacts, String> {
    let extra: &[&str] = match &feature {
        Some(feature) => &["--features", feature],
        None => &[],
    };
    let efi = compile("nano-boot", extra, "nano-boot")?;
    let mut files: Vec<nano_kernel::fat::File> = Vec::new();
    if let Some(initrd) = &media.initrd {
        files.push((b"INITRD     ", initrd));
    }
    if let Some(model) = &media.model {
        files.push((b"MODEL      ", model));
    }
    if let Some(packages) = &media.packages {
        files.push((b"PACKAGES   ", packages));
    }
    // Los paquetes del medio se eligen con el catálogo de este árbol.
    let catalog = match media.packages {
        Some(_) => Some(repo::catalog()?),
        None => None,
    };
    // Sin preguntas no hay descarga: el medio trae sus controladores.
    let unattended = media.install.is_some() || media.remove.is_some();
    let drivers = match unattended || media.packages.is_some() {
        true => Some(drivers()?),
        false => None,
    };
    if let Some(drivers) = &drivers {
        files.push((b"DRIVERS    ", drivers));
    }
    if let Some(catalog) = &catalog {
        files.push((b"CATALOG    ", catalog));
    }
    // Lo que arranca los discos que instale este medio.
    let installs = media.setup.is_some() || media.install.is_some() || media.live.is_some();
    let loader = match installs {
        true => Some(compile("nano-loader", &[], "nano-loader")?),
        false => None,
    };
    if let Some(loader) = &loader {
        files.push((b"LOADER     ", loader));
    }
    if let Some(profile) = media.live {
        files.push((b"SESSION    ", b"1\n"));
        files.push((b"LIVE       ", b"1\n"));
        files.push((b"PROFILES   ", profile.as_bytes()));
    }
    if let Some(repository) = &media.setup {
        files.push((b"SETUP      ", repository.as_bytes()));
    }
    if let Some(selection) = media.install {
        files.push((b"INSTALL    ", selection.as_bytes()));
    }
    if let Some(name) = media.remove {
        files.push((b"REMOVE     ", name.as_bytes()));
    }
    let iso = image::iso(&image::esp(&efi, &files)?);
    match name {
        "nano-setup" => usb_folder("usb", &efi, &files)?,
        "nanoos-live" => usb_folder("usb-live", &efi, &files)?,
        _ => {}
    }
    let out = root().join("build");
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let path = out.join(format!("{name}.iso"));
    fs::write(&path, &iso).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Artifacts {
        initrd_bytes: media.initrd.map_or(0, |i| i.len()),
        efi_bytes: efi.len(),
        iso_bytes: iso.len(),
        iso: path,
    })
}

/// Los mismos archivos que lleva la ISO, sueltos: copiados a una memoria USB en
/// FAT32 arrancan en un equipo UEFI.
fn usb_folder(name: &str, efi: &[u8], files: &[(&[u8; 11], &[u8])]) -> Result<(), String> {
    let out = root().join("build").join(name);
    if out.exists() {
        fs::remove_dir_all(&out).map_err(|e| e.to_string())?;
    }
    let boot = out.join("EFI").join("BOOT");
    let nano = out.join("EFI").join("NANO");
    fs::create_dir_all(&boot).map_err(|e| e.to_string())?;
    fs::create_dir_all(&nano).map_err(|e| e.to_string())?;
    fs::write(boot.join("BOOTX64.EFI"), efi).map_err(|e| e.to_string())?;
    for (name, data) in files {
        let name = String::from_utf8_lossy(*name);
        fs::write(nano.join(name.trim_end()), data).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn expect(run: &qemu::Run, code: i32, markers: &[&str]) -> Result<(), String> {
    let mut rest = run.serial.as_str();
    for marker in markers {
        let at = rest
            .find(marker)
            .ok_or_else(|| format!("falta `{marker}` (o está fuera de orden):\n{}", run.serial))?;
        rest = &rest[at + marker.len()..];
    }
    if run.exit_code != Some(code) {
        return Err(format!(
            "código de QEMU {:?}, se esperaba {code}:\n{}",
            run.exit_code, run.serial
        ));
    }
    Ok(())
}

/// Las pruebas de la consola en las tres arquitecturas, a la vez.
fn console() -> Result<(), String> {
    std::thread::scope(|scope| {
        let running = [
            ("x86_64", scope.spawn(setup_tests::console)),
            ("arm64", scope.spawn(|| virt::console("arm64"))),
            ("riscv64", scope.spawn(|| virt::console("riscv64"))),
        ];
        let mut failed = Vec::new();
        for (name, thread) in running {
            let result = thread.join().unwrap_or_else(|_| Err("panic".into()));
            if let Err(error) = result {
                failed.push(format!("{name}: {error}"));
            }
        }
        match failed.is_empty() {
            true => Ok(()),
            false => Err(failed.join("\n")),
        }
    })
}

fn test() -> Result<(), String> {
    cargo(&["test", "--quiet"])?;

    // Cada caso es una imagen: (feature, salida esperada, marcas en orden).
    let cases: [(Option<&str>, i32, &[&str]); 9] = [
        (
            None,
            QEMU_SUCCESS,
            &[
                "NANO boot",
                "NANO cpu.exceptions=ok",
                "NANO mem.usable_kib=",
                "NANO paging=ok",
                "NANO mem.reclaimed_kib=",
                "NANO mem.frames=ok",
                "NANO heap=ok",
                "NANO timer=ok",
                "NANO process.log pid=3 name=client echo ok",
                "NANO processes exited=2 killed=1",
                "NANO processes.leaked_bytes=0",
                "NANO READY",
            ],
        ),
        (
            Some("selftest-panic"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO PANIC", "selftest"],
        ),
        (
            Some("selftest-fault"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION vector=6"],
        ),
        // #PF: error 0x0 = lectura sin página; 0x3 = escritura protegida;
        // 0x11 = ejecución protegida.
        (
            Some("selftest-null"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION vector=14 error=0x0 "],
        ),
        (
            Some("selftest-write-code"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION vector=14 error=0x3 "],
        ),
        (
            Some("selftest-exec-data"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION vector=14 error=0x11 "],
        ),
        (
            Some("selftest-overflow"),
            QEMU_FAILURE,
            &[
                "NANO timer=ok",
                "NANO stack.overflow",
                "NANO EXCEPTION vector=8",
            ],
        ),
        (
            Some("selftest-memory"),
            QEMU_SUCCESS,
            &["NANO selftest.memory=ok", "NANO READY"],
        ),
        (
            Some("selftest-timer"),
            QEMU_SUCCESS,
            &["NANO selftest.timer_ms=", "NANO READY"],
        ),
    ];
    for (feature, code, markers) in cases {
        let name = &feature.map_or("nano".into(), |f| format!("nano-{f}"));
        let artifacts = build(name, feature, Initrd::Programs(&PROGRAMS))?;
        let run = qemu::headless(Some(&artifacts.iso), &[], TIMEOUT)?;
        expect(&run, code, markers).map_err(|e| format!("{name}: {e}"))?;
        println!("ok qemu::{name}");
    }
    inventory()?;
    userland()?;
    install_tests::run()?;
    platform_tests::run()?;
    setup_tests::run()?;
    net_tests::run()?;
    gui_tests::run()?;
    ai_tests::run()?;
    virt::test()
}

/// El modelo no se distribuye: hay que descargarlo aparte.
const MODEL_PATH: &str = "models/stories260K.gguf";

fn model() -> Result<Vec<u8>, String> {
    fs::read(root().join(MODEL_PATH))
        .map_err(|e| format!("{MODEL_PATH}: {e} (ver README, sección IA)"))
}

/// ISO que instala en un disco vacío los macromódulos dados.
fn installer(selection: &str) -> Result<PathBuf, String> {
    let selection = if selection.is_empty() {
        "server"
    } else {
        selection
    };
    let names: Vec<&str> = selection.split_whitespace().collect();
    repo::parsed()?
        .plan(
            &names,
            &[],
            nano_kernel::module::Arch::X86_64,
            nano_abi::VERSION as u16,
            nano_driver::VERSION as u16,
        )
        .map_err(|e| format!("selección `{selection}`: {e:?}"))?;
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&net_tests::REPOSITORY)?),
        install: Some(selection),
        setup: None,
        remove: None,
        model: if selection.split_whitespace().any(|s| s == "ai") {
            Some(model()?)
        } else {
            None
        },
    };
    Ok(build_media("nano-install", None, media)?.iso)
}

/// Arranca el servidor HTTP sin instalar, en http://127.0.0.1:8080/.
fn serve() -> Result<(), String> {
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&["logger", "httpd"])?),
        setup: None,
        install: None,
        remove: None,
        model: None,
    };
    let iso = build_media("nano-serve", None, media)?.iso;
    println!("http://127.0.0.1:8080/");
    let args = net_tests::net_args(8080);
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    qemu::interactive(&iso, &extra, false)
}
/// Abre el escritorio en una ventana de QEMU, sin instalar.
fn desktop() -> Result<(), String> {
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&["logger", "desktop"])?),
        setup: None,
        install: None,
        remove: None,
        model: None,
    };
    let iso = build_media("nano-desktop", None, media)?.iso;
    qemu::interactive(&iso, &[], true)
}

/// Genera un cuento con el modelo, dentro del sistema.
fn ai() -> Result<(), String> {
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&["logger", "storyteller"])?),
        setup: None,
        install: None,
        remove: None,
        model: Some(model()?),
    };
    let iso = build_media("nano-ai", None, media)?.iso;
    let run = qemu::headless(Some(&iso), &[], TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, &["NANO model bytes=", "NANO READY"])?;
    for line in run.serial.lines().filter(|l| l.contains("storyteller")) {
        println!("{line}");
    }
    Ok(())
}

/// Aislamiento, mensajes y arranque con un initrd hostil, roto o ausente.
fn userland() -> Result<(), String> {
    let hostile = ["echo", "reader", "porter", "spinner", "prober", "client"];
    let cases: [(&str, Initrd, &[&str]); 3] = [
        (
            "hostile",
            Initrd::Programs(&hostile),
            &[
                "name=reader vector=14 error=0x5 address=0x100000\r",
                "name=porter vector=13 ",
                "name=spinner reason=budget",
                "NANO security.denied pid=5 name=prober call=",
                "type=service-denied pid=5 value=8",
                "name=prober arguments rejected",
                "name=prober code=0",
                "name=client echo ok",
                "name=client code=0",
                "name=echo code=0",
                "NANO processes exited=3 killed=3",
                "NANO processes.leaked_bytes=0",
            ],
        ),
        ("damaged", Initrd::Damaged, &["NANO initrd=invalid"]),
        ("absent", Initrd::Absent, &["NANO initrd=absent"]),
    ];
    for (name, initrd, wanted) in cases {
        let artifacts = build(&format!("nano-initrd-{name}"), None, initrd)?;
        let run = qemu::headless(Some(&artifacts.iso), &[], TIMEOUT)?;
        expect(&run, QEMU_SUCCESS, &["NANO READY"]).map_err(|e| format!("{name}: {e}"))?;
        // El orden entre procesos depende del temporizador.
        if let Some(missing) = wanted.iter().find(|w| !run.serial.contains(*w)) {
            return Err(format!("{name}: falta `{missing}`:\n{}", run.serial));
        }
        if run.serial.contains("should not get here") {
            return Err(format!("{name}: un proceso hostil siguió:\n{}", run.serial));
        }
        println!("ok userland::{name}");
    }
    Ok(())
}

/// Lo que `q35` trae de serie, no network.
const Q35: [&str; 5] = [
    "00:00.0 8086:29c0 class=06.00.00", // puente host
    "00:01.0 1234:1111 class=03.00.00", // VGA
    "00:1f.0 8086:2918 class=06.01.00", // puente ISA
    "00:1f.2 8086:2922 class=01.06.01", // AHCI
    "00:1f.3 8086:2930 class=0c.05.00", // SMBus
];

/// El inventario debe coincidir exactamente con la máquina configurada, y solo
/// se cargan los módulos cuyo hardware existe.
fn inventory() -> Result<(), String> {
    /// (nombre, argumentos de QEMU, CPUs, PCI, marcas de los módulos)
    type Machine<'a> = (&'a str, &'a [&'a str], u32, &'a [&'a str], &'a [&'a str]);

    let artifacts = build("nano", None, Initrd::Programs(&PROGRAMS))?;
    // Dos virtio-rng: uno en el bus 0 y otro detrás de un puerto PCIe.
    let extra = [
        "-smp",
        "4",
        "-device",
        "virtio-rng-pci,addr=04.0",
        "-device",
        "pcie-root-port,id=rp0,addr=05.0,chassis=1",
        "-device",
        "virtio-rng-pci,bus=rp0",
    ];
    let added = [
        "00:04.0 1af4:1005 class=00.ff.00",
        "00:05.0 1b36:000c class=06.04.00",
        "01:00.0 1af4:1044 class=00.ff.00",
    ];
    let mut extended: Vec<&str> = Q35.iter().chain(&added).copied().collect();
    extended.sort_unstable();

    // Solo interfaz antigua: el módulo debe fallar sin tumbar el arranque.
    let legacy = ["-device", "virtio-rng-pci,disable-modern=on,addr=04.0"];
    let mut with_legacy: Vec<&str> = Q35.iter().chain(&added[..1]).copied().collect();
    with_legacy.sort_unstable();

    let machines: [Machine; 3] = [
        (
            "q35",
            &[],
            1,
            &Q35,
            &["NANO modules installed=10 loaded=0 active=0"],
        ),
        (
            "q35-extra",
            &extra,
            4,
            &extended,
            &[
                "NANO module.virtio-pci=active",
                "NANO module.virtio-rng=active devices=2",
                "NANO modules installed=10 loaded=2 active=2",
            ],
        ),
        (
            "q35-legacy",
            &legacy,
            1,
            &with_legacy,
            &[
                "NANO module.virtio-rng=failed Start(\"no modern virtio interface\")",
                "NANO hw.unclaimed 00:04.0 1af4:1005",
                "NANO modules installed=10 loaded=2 active=1",
            ],
        ),
    ];
    for (name, args, cpus, devices, modules) in machines {
        let run = qemu::headless(Some(&artifacts.iso), args, TIMEOUT)?;
        let cpus = format!("NANO hw.cpus={cpus}");
        let count = format!("NANO hw.pci_devices={}", devices.len());
        let mut markers = vec![cpus.as_str(), "rejected=0", count.as_str()];
        markers.extend_from_slice(modules);
        markers.push("NANO READY");
        expect(&run, QEMU_SUCCESS, &markers).map_err(|e| format!("{name}: {e}"))?;
        let found: Vec<&str> = run
            .serial
            .lines()
            .filter_map(|line| line.trim_end().strip_prefix("NANO pci "))
            .collect();
        if found != devices {
            return Err(format!("{name}: PCI {found:#?}, se esperaba {devices:#?}"));
        }
        within_budget(&run.serial).map_err(|e| format!("{name}: {e}"))?;
        println!("ok machine::{name}");
    }
    Ok(())
}
/// Ningún módulo usa más RAM de la que declara su manifiesto.
fn within_budget(serial: &str) -> Result<(), String> {
    for line in serial.lines().filter(|l| l.contains(" ram_bytes=")) {
        let field = |key: &str| {
            line.split_once(key)
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| format!("línea sin `{key}`: {line}"))
        };
        if field("ram_bytes=")? > field("declared_kib=")? * 1024 {
            return Err(format!("supera la RAM declarada: {line}"));
        }
    }
    Ok(())
}

fn value(serial: &str, key: &str) -> Result<u64, String> {
    serial
        .lines()
        .find_map(|line| line.split_once(key))
        .and_then(|(_, rest)| rest.trim().parse().ok())
        .ok_or_else(|| format!("la salida no contiene `{key}`"))
}

fn measure() -> Result<(), String> {
    const RUNS: usize = 5;
    let artifacts = build("nano", None, Initrd::Programs(&PROGRAMS))?;
    let (mut wall, mut kernel, mut serial) = (Vec::new(), Vec::new(), String::new());
    for _ in 0..RUNS {
        let run = qemu::headless(Some(&artifacts.iso), &[], TIMEOUT)?;
        expect(&run, QEMU_SUCCESS, &["NANO READY"])?;
        wall.push(run.ready_after.ok_or("sin READY")?.as_millis() as u64);
        kernel.push(value(&run.serial, "boot.kernel_us=")?);
        serial = run.serial;
    }
    wall.sort_unstable();
    kernel.sort_unstable();
    println!("efi_bytes={}", artifacts.efi_bytes);
    println!("iso_bytes={}", artifacts.iso_bytes);
    println!("initrd_bytes={}", artifacts.initrd_bytes);
    for key in [
        "mem.total_kib=",
        "mem.usable_kib=",
        "mem.boot_reclaimable_kib=",
        "mem.kernel_image_kib=",
        "mem.kernel_stack_kib=",
        "mem.reclaimed_kib=",
        "mem.page_tables_kib=",
        "mem.frame_bitmap_kib=",
        "mem.heap_kib=",
        "mem.free_kib=",
    ] {
        println!("{key}{}", value(&serial, key)?);
    }
    println!(
        "boot.qemu_to_ready_ms median={} min={} max={}",
        wall[RUNS / 2],
        wall[0],
        wall[RUNS - 1]
    );
    println!(
        "boot.kernel_us median={} min={} max={}",
        kernel[RUNS / 2],
        kernel[0],
        kernel[RUNS - 1]
    );
    Ok(())
}

/// Puerto del repositorio cuando no se indica otro.
const REPOSITORY_PORT: u16 = 8000;

/// Sirve el repositorio hasta que se cierre: solo a este equipo o, con `lan`, a
/// toda la red local.
fn serve_repository(lan: bool) -> Result<(), String> {
    let directory = repo::generate()?;
    let address = if lan {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    repo::serve(directory, address, REPOSITORY_PORT, repo::Log::default())?;
    println!("escuchando en {address}:{REPOSITORY_PORT} (Ctrl+C para cerrar)");
    loop {
        std::thread::park();
    }
}

/// Abre el instalador en una ventana, con red, repositorio y `build/nano.img`.
/// El disco solo se crea si no existe.
fn run_installer() -> Result<(), String> {
    let directory = repo::generate()?;
    let local = Ipv4Addr::LOCALHOST;
    repo::serve(directory, local, REPOSITORY_PORT, repo::Log::default())?;
    let iso = setup_tests::medium("nano-setup", setup_tests::host(REPOSITORY_PORT), None)?;
    let disk = root().join("build").join("nano.img");
    if !disk.exists() {
        install_tests::blank_disk("nano.img")?;
    }
    let args = install_tests::disk_args(&disk, "");
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    extra.extend(setup_tests::NETWORK);
    qemu::interactive(&iso, &extra, true)
}

/// Arranca el sistema instalado en `build/nano.img`, sin ISO.
fn boot_disk() -> Result<(), String> {
    let disk = root().join("build").join("nano.img");
    if !disk.exists() {
        return Err("no hay build/nano.img; instala antes con `cargo xtask run`".into());
    }
    let args = install_tests::disk_args(&disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    qemu::console(&extra)
}

/// Perfiles con ISO propia; `base` es la mínima, que descarga lo demás.
const ISO_PROFILES: [&str; 5] = ["base", "core", "server", "desktop", "live"];

/// `cargo xtask iso <perfil>`: medios de instalación con los paquetes del
/// perfil dentro, para las tres arquitecturas.
fn isos(profile: &str) -> Result<(), String> {
    if !ISO_PROFILES.contains(&profile) {
        return Err(format!("uso: cargo xtask iso <{}>", ISO_PROFILES.join("|")));
    }
    let repository = setup_tests::host(REPOSITORY_PORT);
    if profile == "live" {
        let wanted = env::args().nth(3);
        return match wanted.as_deref().unwrap_or("server") {
            wanted @ ("server" | "desktop") => live_media(wanted),
            _ => Err("uso: cargo xtask iso live [server|desktop]".into()),
        };
    }
    let (name, packages) = if profile == "base" {
        ("nanoos-base".to_string(), None)
    } else {
        let programs = repo::programs(profile, nano_kernel::module::Arch::X86_64)?;
        let programs: Vec<&str> = programs.to_vec();
        (
            format!("nanoos-{profile}-offline"),
            Some(bundle(&programs)?),
        )
    };
    println!(
        "{}",
        setup_tests::medium(&name, repository, packages)?.display()
    );
    for machine in ["arm64", "riscv64"] {
        let medium = match profile {
            "base" => None,
            _ => Some(profile),
        };
        let path = virt::medium(machine, &setup_tests::host(REPOSITORY_PORT), medium)?;
        println!("{}", path.display());
    }
    Ok(())
}

/// La imagen en vivo: arranca sin instalador en `profile`, la consola si no se
/// pide el escritorio, y no escribe por su cuenta en ningún disco.
fn live_media(profile: &str) -> Result<(), String> {
    println!("{}", live_iso(profile)?.display());
    for machine in ["arm64", "riscv64"] {
        println!("{}", virt::live(machine)?.display());
    }
    Ok(())
}

/// La de x86-64.
fn live_iso(profile: &str) -> Result<PathBuf, String> {
    let programs = repo::programs(profile, nano_kernel::module::Arch::X86_64)?;
    let media = Media {
        live: Some(profile),
        initrd: None,
        packages: Some(bundle(&programs)?),
        install: None,
        remove: None,
        model: None,
        setup: None,
    };
    Ok(build_media("nanoos-live", None, media)?.iso)
}

fn main() -> ExitCode {
    let task = env::args().nth(1).unwrap_or_default();
    let result = match task.as_str() {
        // `nombre:puerto` de otro repositorio, si no es el del anfitrión.
        "build" => setup_tests::medium(
            "nano-setup",
            env::args()
                .nth(2)
                .unwrap_or_else(|| setup_tests::host(REPOSITORY_PORT)),
            None,
        )
        .map(|iso| println!("{}", iso.display())),
        "run" => run_installer(),
        "boot" => boot_disk(),
        "repo" => serve_repository(env::args().any(|a| a == "--lan")),
        "demo" => build("nano", None, Initrd::Programs(&PROGRAMS))
            .and_then(|a| qemu::interactive(&a.iso, &[], false)),
        "test" => test(),
        "console" => console(),
        "measure" => measure(),
        "installer" => {
            let selection: Vec<String> = env::args().skip(2).collect();
            installer(&selection.join(" ")).map(|iso| println!("{}", iso.display()))
        }
        "serve" => serve(),
        "iso" => isos(&env::args().nth(2).unwrap_or_default()),
        "desktop" => desktop(),
        "ai" => ai(),
        "app" => apps::command(&env::args().skip(2).collect::<Vec<_>>()),
        // Solo lo que toca a las tarjetas de red, en las tres arquitecturas.
        "nics" => setup_tests::nics().and_then(|()| virt::nics()),
        "disks" => install_tests::run().and_then(|()| virt::disks()),
        "irqs" => setup_tests::irqs().and_then(|()| virt::irqs()),
        "virt" => {
            let arg = |n| env::args().nth(n).unwrap_or_default();
            match arg(3).as_str() {
                "media" => virt::media(&arg(2), &arg(4)),
                _ => virt::run(&arg(2)),
            }
        }
        _ => {
            Err("uso: cargo xtask <build|run|boot|repo|demo|test|console|measure|installer|serve|desktop|ai|app|virt|nics|disks|irqs|iso>".into())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}
