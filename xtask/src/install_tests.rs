//! Instalación en disco, arranque desde él y rechazo de paquetes alterados.

use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, compile_program, expect};
use crate::{qemu, root, sign};
use std::fs;
use std::path::{Path, PathBuf};

const DISK_BYTES: usize = 16 * 1024 * 1024;

pub fn blank_disk(name: &str) -> Result<PathBuf, String> {
    let path = root().join("build").join(name);
    fs::write(&path, vec![0; DISK_BYTES]).map_err(|e| e.to_string())?;
    Ok(path)
}

/// El disco tras AHCI (el de q35), NVMe o SDHCI; `devices` van separados por espacios.
fn drive(disk: &Path, devices: &str) -> Vec<String> {
    let mut args = vec![
        "-drive".into(),
        format!("file={},format=raw,if=none,id=d0", disk.display()),
    ];
    for device in devices.split_whitespace() {
        args.extend(["-device".into(), device.into()]);
    }
    args
}

/// El identificador PCI del controlador de `module` que avisa por interrupción;
/// `None` si sigue sondeando o no se puede observar: la tarjeta SD de QEMU
/// contesta al instante y su controlador nunca llega a dormirse, y la NVMe casi
/// siempre igual (la comprueba `cargo xtask irqs`).
pub fn interrupting(module: &str) -> Option<&'static str> {
    Some(match module {
        "ahci" => "device=8086:2922",
        "virtio-scsi" => "device=1af4:10",
        "pvscsi" => "device=15ad:07c0",
        "mptsas" => "device=1000:00",
        "megaraid" => "device=1000:00",
        _ => return None,
    })
}

/// Instala y arranca de cada tipo de disco con su controlador de paquete.
fn controllers(installer: &Path) -> Result<(), String> {
    for (name, module, device) in [
        ("ahci", "ahci", "ide-hd,drive=d0,bus=ide.0"),
        ("nvme", "nvme", "nvme,drive=d0,serial=nano"),
        ("ide", "ide", "piix3-ide,id=p ide-hd,drive=d0,bus=p.0"),
        (
            "virtio-scsi",
            "virtio-scsi",
            "virtio-scsi-pci,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        ("pvscsi", "pvscsi", "pvscsi,id=s scsi-hd,drive=d0,bus=s.0"),
        (
            "megaraid",
            "megaraid",
            "megasas,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        (
            "megaraid-gen2",
            "megaraid",
            "megasas-gen2,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        (
            "mptsas",
            "mptsas",
            "mptsas1068,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        ("ufs", "ufs", "ufs,id=u ufs-lu,drive=d0,bus=u,lun=0"),
        ("sd", "sdhci", "sdhci-pci sd-card,drive=d0"),
        ("emmc", "sdhci", "sdhci-pci emmc,drive=d0"),
        ("usb", "usb-storage", "qemu-xhci usb-storage,drive=d0"),
        (
            "usb-hub",
            "usb-storage",
            "qemu-xhci,id=x usb-hub,bus=x.0,port=1 usb-storage,bus=x.0,port=1.1,drive=d0",
        ),
        // Los mismos, confinados por la IOMMU.
        (
            "ahci-iommu",
            "ahci",
            "intel-iommu ide-hd,drive=d0,bus=ide.0",
        ),
        (
            "nvme-iommu",
            "nvme",
            "intel-iommu nvme,drive=d0,serial=nano",
        ),
        (
            "ide-iommu",
            "ide",
            "intel-iommu piix3-ide,id=p ide-hd,drive=d0,bus=p.0",
        ),
        (
            "pvscsi-iommu",
            "pvscsi",
            "intel-iommu pvscsi,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        (
            "megaraid-iommu",
            "megaraid",
            "intel-iommu megasas,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        (
            "mptsas-iommu",
            "mptsas",
            "intel-iommu mptsas1068,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        (
            "sd-iommu",
            "sdhci",
            "intel-iommu sdhci-pci sd-card,drive=d0",
        ),
        (
            "usb-iommu",
            "usb-storage",
            "intel-iommu qemu-xhci usb-storage,drive=d0",
        ),
    ] {
        let disk = blank_disk(&format!("disk-{name}.img"))?;
        let args = drive(&disk, device);
        let extra: Vec<&str> = args.iter().map(String::as_str).collect();
        let loaded = format!("NANO module.{module}=active devices=1 source=package");
        let installed = [&loaded, "NANO install=ok disk=0", "NANO READY"];
        let run = qemu::headless(Some(installer), &extra, TIMEOUT)?;
        expect(&run, QEMU_SUCCESS, &installed).map_err(|e| format!("{name}: {e}"))?;
        if let Some(wanted) = interrupting(module)
            && !run.serial.contains(wanted)
        {
            return Err(format!("{name}: sin interrupción:\n{}", run.serial));
        }
        if name.ends_with("-iommu")
            && (!run.serial.contains("NANO iommu=vt-d") || run.serial.contains("iommu.fault"))
        {
            return Err(format!("{name}: la IOMMU no está bien:\n{}", run.serial));
        }
        println!("ok install::installs-on-{name}");
        // El firmware de QEMU no arranca de estos discos: ahí se comprueba que el
        // controlador relee la tabla, y lo escrito arrancando la imagen como virtio.
        let unbootable = ["sdhci", "ufs", "pvscsi", "megaraid", "mptsas"].contains(&module);
        let (step, iso, args, wanted) = if unbootable {
            let skipped = "NANO install.skipped disk=0 NotEmpty";
            (
                "rereads",
                Some(installer),
                args,
                [&loaded, skipped, "NANO READY"],
            )
        } else {
            let echoed = "name=client echo ok";
            ("boots", None, args, [&loaded, echoed, "NANO READY"])
        };
        let extra: Vec<&str> = args.iter().map(String::as_str).collect();
        let run = qemu::headless(iso, &extra, TIMEOUT)?;
        expect(&run, QEMU_SUCCESS, &wanted).map_err(|e| format!("{name}: {e}"))?;
        println!("ok install::{step}-on-{name}");
        if unbootable {
            boot(
                &format!("boots-what-{name}-wrote"),
                None,
                Some((&disk, "")),
                &["name=client echo ok"],
            )?;
        }
    }
    Ok(())
}

pub fn disk_args(disk: &Path, options: &str) -> [String; 4] {
    [
        "-drive".into(),
        format!("file={},format=raw,if=none,id=d0", disk.display()),
        "-device".into(),
        format!("virtio-blk-pci,drive=d0{options}"),
    ]
}

/// Arranca (de la ISO si se da, con el disco si se da) y busca las líneas.
fn boot(
    name: &str,
    iso: Option<&Path>,
    disk: Option<(&Path, &str)>,
    wanted: &[&str],
) -> Result<(), String> {
    let args = disk.map(|(path, options)| disk_args(path, options));
    let extra: Vec<&str> = args.iter().flatten().map(String::as_str).collect();
    let run = qemu::headless(iso, &extra, TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, &["NANO READY"]).map_err(|e| format!("{name}: {e}"))?;
    if let Some(missing) = wanted.iter().find(|w| !run.serial.contains(*w)) {
        return Err(format!("{name}: falta `{missing}`:\n{}", run.serial));
    }
    println!("ok install::{name}");
    Ok(())
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| e.to_string())
}

pub fn run() -> Result<(), String> {
    let key = sign::key()?;
    let mut good = Vec::new();
    for name in ["echo", "client"] {
        good.extend(sign::package(&key, name, &compile_program(name)?));
    }
    // El mismo lote con un tercer paquete alterado tras firmarlo.
    let mut third = sign::package(&key, "reader", &compile_program("reader")?);
    let middle = third.len() / 2;
    third[middle] ^= 1;
    let altered = [good.clone(), third].concat();

    let media = |name, bundle: &[u8], install: bool| {
        build_media(
            name,
            None,
            Media {
                live: None,
                initrd: None,
                packages: Some(bundle.to_vec()),
                install: install.then_some("*"),
                remove: None,
                setup: None,
                model: None,
            },
        )
        .map(|a| a.iso)
    };
    let installer = media("nano-install-test", &good, true)?;
    let bad_installer = media("nano-install-altered", &altered, true)?;
    let live = media("nano-packages-altered", &altered, false)?;

    let disk = blank_disk("disk.img")?;
    boot(
        "to-empty-disk",
        Some(&installer),
        Some((&disk, "")),
        &[
            "NANO module.virtio-blk=active devices=1 source=package",
            "NANO package name=client version=0.1.0 signature=ok",
            "NANO install=ok disk=0",
        ],
    )?;

    // Sin la ISO, y con la variante moderna del dispositivo.
    boot(
        "boots-from-disk",
        None,
        Some((&disk, ",disable-legacy=on")),
        &[
            "NANO initrd=absent",
            "NANO package name=echo version=0.1.0 signature=ok",
            "name=client echo ok",
            "NANO processes exited=2 killed=0",
        ],
    )?;

    let installed = read(&disk)?;
    boot(
        "keeps-a-used-disk",
        Some(&installer),
        Some((&disk, "")),
        &[
            "NANO install.skipped disk=0 NotEmpty",
            "NANO install=failed Disk(NotEmpty)",
        ],
    )?;
    if read(&disk)? != installed {
        return Err("se escribió en un disco con datos".into());
    }

    let untouched = blank_disk("disk-altered.img")?;
    boot(
        "rejects-altered-package",
        Some(&bad_installer),
        Some((&untouched, "")),
        &[
            "NANO package.rejected name=reader reason=Signature",
            "NANO install=failed RejectedPackage",
        ],
    )?;
    if read(&untouched)?.iter().any(|&b| b != 0) {
        return Err("un lote alterado llegó a escribir en el disco".into());
    }

    controllers(&installer)?;
    boot(
        "without-disk",
        Some(&installer),
        None,
        &["NANO install=failed NoDisk"],
    )?;
    boot(
        "runs-only-signed-programs",
        Some(&live),
        None,
        &[
            "NANO package.rejected name=reader reason=Signature",
            "name=client echo ok",
            "NANO processes exited=2 killed=0",
        ],
    )
}
