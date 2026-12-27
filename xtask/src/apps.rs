//! `cargo xtask app`: empaquetar aplicaciones, el disco FAT32 que las lleva y
//! QEMU con él.
//! Sustituir una aplicación solo toca ese disco: ni kernel ni ISO.

use crate::root;
use nano_kernel::apkg;
use nano_kernel::fat32;
use nano_kernel::install::{Disk, DiskError};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SECTOR: usize = 512;
/// 64 MiB: con grupos de un sector ya son más de los que exige FAT32.
const SECTORS: u32 = 128 * 1024;
const RESERVED: u32 = 32;
const FAT_SECTORS: u32 = 1024;

struct Image(Vec<u8>);

impl Disk for Image {
    fn sectors(&self) -> u64 {
        (self.0.len() / SECTOR) as u64
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        let at = sector as usize * SECTOR;
        data.copy_from_slice(self.0.get(at..at + data.len()).ok_or(DiskError)?);
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        let at = sector as usize * SECTOR;
        let room = self.0.get_mut(at..at + data.len()).ok_or(DiskError)?;
        room.copy_from_slice(data);
        Ok(())
    }
}

/// Un volumen FAT32 vacío con la carpeta `bin`.
fn format() -> Image {
    let mut image = vec![0; SECTORS as usize * SECTOR];
    let mut put = |at: usize, bytes: &[u8]| image[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &[0xEB, 0x58, 0x90]);
    put(3, b"NANOOS  ");
    put(11, &(SECTOR as u16).to_le_bytes());
    put(13, &[1]);
    put(14, &(RESERVED as u16).to_le_bytes());
    put(16, &[2]);
    put(21, &[0xF8]);
    put(32, &SECTORS.to_le_bytes());
    put(36, &FAT_SECTORS.to_le_bytes());
    put(44, &2_u32.to_le_bytes());
    put(66, &[0x29]);
    put(71, b"NANO APPS  FAT32   ");
    put(510, &[0x55, 0xAA]);
    for copy in 0..2 {
        let at = (RESERVED + copy * FAT_SECTORS) as usize * SECTOR;
        // Las dos reservadas, la raíz (grupo 2) y `bin` (grupo 3).
        for (i, entry) in [0x0FFF_FFF8_u32, 0x0FFF_FFFF, 0x0FFF_FFFF, 0x0FFF_FFFF]
            .iter()
            .enumerate()
        {
            put(at + i * 4, &entry.to_le_bytes());
        }
    }
    let data = (RESERVED + 2 * FAT_SECTORS) as usize * SECTOR;
    let mut entry = |at: usize, name: &[u8; 11], cluster: u16| {
        put(at, name);
        put(at + 11, &[0x10]);
        put(at + 26, &cluster.to_le_bytes());
    };
    entry(data, b"BIN        ", 3);
    entry(data + SECTOR, b".          ", 3);
    entry(data + SECTOR + 32, b"..         ", 0);
    Image(image)
}

fn default_disk() -> PathBuf {
    root().join("build").join("apps.img")
}

const TARGETS: [(&str, &str); 3] = [
    ("x86_64", "x86_64-unknown-none"),
    ("arm64", "aarch64-unknown-none-softfloat"),
    ("riscv64", "riscv64imac-unknown-none-elf"),
];

/// Compila `sdk/examples/<name>` para las tres arquitecturas y compone
/// `build/<id>_<versión>.nano` con su `app.txt`. Los ficheros de `res/`, si
/// los hay, van como recursos.
pub fn package(name: &str, version: Option<&str>) -> Result<(String, Vec<u8>), String> {
    let folder = root().join("sdk").join("examples").join(name);
    let manifest = folder.join("app.txt");
    let text = fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .map(str::trim)
    };
    let id = field("id")
        .filter(|id| apkg::valid_id(id))
        .ok_or("app.txt: id")?;
    let version = version
        .or_else(|| field("version"))
        .ok_or("app.txt: version")?;
    apkg::parse_version(version).ok_or("la versión es x.y.z")?;
    let mut programs = Vec::new();
    for (arch, target) in TARGETS {
        crate::cargo(&[
            "build",
            "--quiet",
            "--release",
            "-p",
            name,
            "--target",
            target,
        ])?;
        let binary = root()
            .join("target")
            .join(target)
            .join("release")
            .join(name);
        let data = fs::read(&binary).map_err(|e| format!("{}: {e}", binary.display()))?;
        programs.push((arch, data));
    }
    let mut resources = Vec::new();
    for entry in fs::read_dir(folder.join("res")).into_iter().flatten() {
        let entry = entry.map_err(|e| e.to_string())?;
        let data = fs::read(entry.path()).map_err(|e| e.to_string())?;
        resources.push((entry.file_name().to_string_lossy().into_owned(), data));
    }
    resources.sort();
    let programs: Vec<(&str, &[u8])> = programs.iter().map(|(a, d)| (*a, &d[..])).collect();
    let resources: Vec<(&str, &[u8])> = resources.iter().map(|(n, d)| (&n[..], &d[..])).collect();
    let requires = field("requires").unwrap_or_default();
    let package = apkg::build(id, version, requires, &programs, &resources);
    apkg::parse(&package).map_err(|e| e.to_string())?;
    Ok((format!("{id}_{version}.nano"), package))
}

fn pack(name: &str, version: Option<&str>) -> Result<(), String> {
    let (file, package) = package(name, version)?;
    let out = root().join("build").join(file);
    fs::create_dir_all(root().join("build")).map_err(|e| e.to_string())?;
    fs::write(&out, &package).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("{} ({} bytes)", out.display(), package.len());
    Ok(())
}

/// `build/catalog/`: un catálogo de prueba con la forma que tendrá
/// `nanoos-packages`, hecho con los paquetes de `build/`. Sin firmar.
fn index() -> Result<(), String> {
    let out = root().join("build").join("catalog");
    fs::create_dir_all(out.join("packages")).map_err(|e| e.to_string())?;
    let mut packages = Vec::new();
    for entry in fs::read_dir(root().join("build")).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|x| x == "nano") {
            let data = fs::read(&path).map_err(|e| e.to_string())?;
            packages.push((path, data));
        }
    }
    packages.sort();
    let mut text = String::from("nano-index=1\nsequence=1\n");
    for (path, data) in &packages {
        let package = apkg::parse(data).map_err(|e| format!("{}: {e}", path.display()))?;
        let file = path.file_name().and_then(|n| n.to_str()).ok_or("nombre")?;
        let (major, minor, patch) = package.version;
        let arches: Vec<&str> = package.programs.iter().map(|p| p.0).collect();
        text.push_str(&format!(
            "\nid={}\nversion={major}.{minor}.{patch}\narch={}\nabi={}\nruntime={}\n\
             requires={}\nfile=packages/{file}\nsize={}\nsha256={}\n",
            package.id,
            arches.join(" "),
            package.abi,
            package.runtime,
            package.requires.join(" "),
            data.len(),
            apkg::hash(data),
        ));
        fs::write(out.join("packages").join(file), data).map_err(|e| e.to_string())?;
    }
    fs::write(out.join("index"), text).map_err(|e| e.to_string())?;
    println!("{} paquetes en {}", packages.len(), out.display());
    Ok(())
}

/// Un disco de aplicaciones nuevo con estos archivos en la raíz.
pub fn disk(path: &Path, files: &[(&str, &[u8])]) -> Result<(), String> {
    let mut image = format();
    let volume = fat32::open(&mut image, 0).ok_or("el disco no es FAT32")?;
    for (name, data) in files {
        volume
            .write(&mut image, name.as_bytes(), data)
            .map_err(|e| format!("{name}: {e:?}"))?;
    }
    fs::write(path, &image.0).map_err(|e| format!("{}: {e}", path.display()))
}

/// Copia `file` al disco, que crea si no existe: un paquete `.nano` a la raíz y
/// un ejecutable suelto a `/bin`.
fn put(file: &Path, disk: &Path) -> Result<(), String> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("nombre de archivo no válido")?;
    let data = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut image = match fs::read(disk) {
        Ok(bytes) => Image(bytes),
        Err(_) => format(),
    };
    let volume = fat32::open(&mut image, 0).ok_or("el disco no es FAT32")?;
    let path = match name.ends_with(".nano") {
        true => name.to_string(),
        false => format!("bin/{name}"),
    };
    volume
        .write(&mut image, path.as_bytes(), &data)
        .map_err(|e| format!("{path}: {e:?}"))?;
    if let Some(parent) = disk.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(disk, &image.0).map_err(|e| format!("{}: {e}", disk.display()))?;
    println!("{path} ({} bytes) -> {}", data.len(), disk.display());
    Ok(())
}

/// Arranca la imagen live ya construida con el disco de aplicaciones.
fn run(arch: &str, disk: &Path) -> Result<(), String> {
    let (qemu, image) = match arch {
        "x86_64" => ("qemu-system-x86_64", "nanoos-live.iso"),
        "arm64" => ("qemu-system-aarch64", "nanoos-live-arm64.img"),
        "riscv64" => ("qemu-system-riscv64", "nanoos-live-riscv64.img"),
        _ => return Err("arquitectura: x86_64, arm64 o riscv64".into()),
    };
    let image = root().join("build").join(image);
    for needed in [&image, &disk.to_path_buf()] {
        if !needed.exists() {
            return Err(format!(
                "falta {}: `cargo xtask iso live` y `cargo xtask app put`",
                needed.display()
            ));
        }
    }
    let program = crate::qemu::sibling(qemu)?;
    let share = program.parent().unwrap_or(Path::new(".")).join("share");
    let drive = |file: &Path, extra: &str| format!("file={},{extra}", file.display());
    let mut command = Command::new(&program);
    command.args([
        "-m",
        "256",
        "-nic",
        "none",
        "-no-reboot",
        "-serial",
        "stdio",
    ]);
    command.args([
        "-drive",
        &drive(disk, "format=raw,if=none,id=apps"),
        "-device",
        "virtio-blk-pci,drive=apps",
    ]);
    let flash = |unit: u8, file: &Path, extra: &str| {
        drive(file, &format!("if=pflash,format=raw,unit={unit}{extra}"))
    };
    if arch == "x86_64" {
        command.args(["-machine", "q35", "-cpu", "qemu64,+rdrand"]);
        let code = share.join("edk2-x86_64-code.fd");
        command.args(["-drive", &flash(0, &code, ",readonly=on")]);
        command.arg("-cdrom").arg(&image);
    } else {
        let (machine, code, vars): (&[&str], _, _) = match arch {
            "arm64" => (
                &["-cpu", "cortex-a57"],
                "edk2-aarch64-code.fd",
                "edk2-arm-vars.fd",
            ),
            _ => (
                &["-bios", "default"],
                "edk2-riscv-code.fd",
                "edk2-riscv-vars.fd",
            ),
        };
        let copy = root().join("build").join(vars);
        fs::copy(share.join(vars), &copy).map_err(|e| format!("{vars}: {e}"))?;
        command.args(["-machine", "virt,acpi=off", "-display", "none"]);
        command.args(machine);
        command.args([
            "-drive",
            &flash(0, &share.join(code), ",readonly=on"),
            "-drive",
            &flash(1, &copy, ""),
            "-drive",
            &drive(&image, "format=raw,if=none,id=boot"),
            "-device",
            "virtio-blk-pci,drive=boot,bootindex=0",
            "-device",
            "virtio-rng-pci",
        ]);
    }
    let status = command.status().map_err(|e| format!("{qemu}: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("{qemu} terminó con {status}"))
}

/// `cargo xtask app <pack <ejemplo> [versión] | put <archivo> [disco] |
/// run <arquitectura> [disco]>`.
pub fn command(args: &[String]) -> Result<(), String> {
    let disk = args.get(2).map_or_else(default_disk, PathBuf::from);
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("pack"), Some(name)) => pack(name, args.get(2).map(String::as_str)),
        (Some("index"), None) => index(),
        (Some("put"), Some(file)) => put(Path::new(file), &disk),
        (Some("run"), Some(arch)) => run(arch, &disk),
        _ => Err("uso: cargo xtask app <pack ejemplo [versión]|index|put archivo [disco]|run arquitectura [disco]>".into()),
    }
}
