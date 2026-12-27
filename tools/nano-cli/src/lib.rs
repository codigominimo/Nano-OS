//! Compilar, empaquetar y validar aplicaciones. El instalador es el del
//! sistema: aquí solo se compone el paquete y se comprueba con sus mismas reglas
//! (`nano-pkg`).

pub mod manifest;
pub mod new;

use manifest::{ARCHES, Manifest};
use nano_abi::tr;
use nano_pkg::{apkg, exec};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// El repositorio de Nano OS con el SDK: `NANO_SDK_DIR` o donde se compiló
/// esta herramienta.
pub fn sdk_root() -> PathBuf {
    std::env::var_os("NANO_SDK_DIR").map_or_else(
        || {
            let here = Path::new(env!("CARGO_MANIFEST_DIR"));
            here.ancestors().nth(2).unwrap_or(here).to_path_buf()
        },
        PathBuf::from,
    )
}

fn text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load(project: &Path) -> Result<Manifest, String> {
    manifest::parse(&text(&project.join("nano.toml"))?).map_err(|errors| errors.join("\n"))
}

/// El nombre del ejecutable: el de `[[bin]]` o, si no, el del paquete Cargo.
fn binary_name(project: &Path) -> Result<String, String> {
    let cargo = text(&project.join("Cargo.toml"))?;
    let (mut section, mut package, mut bin) = ("", None, None);
    for line in cargo.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
        } else if let Some((key, value)) = line.split_once('=')
            && key.trim() == "name"
        {
            let value = value.trim().trim_matches(['"', '\'']);
            match section {
                "[package]" => package = Some(value),
                "[[bin]]" => bin = Some(value),
                _ => {}
            }
        }
    }
    bin.or(package)
        .map(String::from)
        .ok_or_else(|| "Cargo.toml: [package] name".into())
}

/// Las arquitecturas pedidas: la de `target` o las del manifiesto.
fn targets(manifest: &Manifest, target: Option<&str>) -> Result<Vec<&'static str>, String> {
    let Some(target) = target else {
        return Ok(manifest.arch.clone());
    };
    manifest::arch(target)
        .filter(|a| manifest.arch.contains(a))
        .map(|a| vec![a])
        .ok_or_else(|| {
            let text = tr!("not in nano.toml arch", "no está en arch de nano.toml");
            format!("{target}: {text}")
        })
}

fn binary(project: &Path, name: &str, arch: &str) -> Result<PathBuf, String> {
    let (_, triple, _) = ARCHES.iter().find(|a| a.0 == arch).ok_or(arch)?;
    Ok(project
        .join("target")
        .join(triple)
        .join("release")
        .join(name))
}

pub fn build(project: &Path, target: Option<&str>) -> Result<Vec<PathBuf>, String> {
    let manifest = load(project)?;
    let name = binary_name(project)?;
    let mut built = Vec::new();
    for arch in targets(&manifest, target)? {
        let (_, triple, _) = ARCHES.iter().find(|a| a.0 == arch).ok_or(arch)?;
        // Sin `--target-dir`, dentro de un workspace iría a su raíz.
        let status = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args(["build", "--release", "--target", triple, "--target-dir"])
            .arg("target")
            .current_dir(project)
            .status()
            .map_err(|e| format!("cargo: {e}"))?;
        if !status.success() {
            return Err(format!(
                "{} {arch}. rustup target add {triple}",
                tr!("build failed for", "falló la compilación para")
            ));
        }
        built.push(binary(project, &name, arch)?);
    }
    Ok(built)
}

/// Los archivos de `resources`, con su ruta relativa con `/`, ordenados.
fn resources(project: &Path, manifest: &Manifest) -> Result<Vec<(String, Vec<u8>)>, String> {
    fn walk(path: &Path, name: &str, into: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("{}: {e}", path.display());
        if path.is_dir() {
            for entry in fs::read_dir(path).map_err(fail)? {
                let entry = entry.map_err(fail)?;
                let child = format!("{name}/{}", entry.file_name().to_string_lossy());
                walk(&entry.path(), &child, into)?;
            }
        } else if !path.ends_with(".gitkeep") {
            into.push((name.into(), fs::read(path).map_err(fail)?));
        }
        Ok(())
    }
    let mut found = Vec::new();
    for entry in &manifest.resources {
        let relative = Path::new(entry);
        let outside = relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)));
        if outside {
            return Err(format!(
                "resources \"{entry}\": {}",
                tr!(
                    "must stay inside the project",
                    "debe quedar dentro del proyecto"
                )
            ));
        }
        let path = project.join(relative);
        // `assets` es el valor por omisión: puede no existir.
        if path.exists() {
            walk(&path, &entry.replace('\\', "/"), &mut found)?;
        } else if entry != "assets" {
            return Err(format!(
                "resources \"{entry}\": {}",
                tr!("not found", "no existe")
            ));
        }
    }
    found.sort();
    Ok(found)
}

/// Comprueba el paquete como lo hará el instalador en cada arquitectura.
pub fn verify(data: &[u8]) -> Result<Vec<String>, String> {
    let package = apkg::parse(data).map_err(|e| e.to_string())?;
    let mut checked = Vec::new();
    for (name, _) in &package.programs {
        let found = ARCHES.iter().find(|a| a.0 == *name);
        let &(arch, _, machine) = found.ok_or_else(|| format!("{name}: arch"))?;
        package
            .program((arch, machine))
            .map_err(|e| format!("{arch}: {e}"))?;
        checked.push(arch.to_string());
    }
    if checked.is_empty() {
        return Err(apkg::Bad::NoArch.to_string());
    }
    Ok(checked)
}

/// El paquete de los ejecutables ya compilados. `version` sustituye a la del
/// manifiesto. Devuelve el nombre del archivo y su contenido.
pub fn package(
    project: &Path,
    target: Option<&str>,
    version: Option<&str>,
) -> Result<(String, Vec<u8>), String> {
    let manifest = load(project)?;
    let version = version.unwrap_or(&manifest.version);
    apkg::parse_version(version).ok_or("version: x.y.z")?;
    let name = binary_name(project)?;
    let mut programs = Vec::new();
    for arch in targets(&manifest, target)? {
        let path = binary(project, &name, arch)?;
        let data = fs::read(&path).map_err(|e| {
            let hint = tr!("run `nano build` first", "ejecuta antes `nano build`");
            format!("{}: {e}; {hint}", path.display())
        })?;
        programs.push((arch, data));
    }
    let resources = resources(project, &manifest)?;
    let programs: Vec<(&str, &[u8])> = programs.iter().map(|(a, d)| (*a, &d[..])).collect();
    let resources: Vec<(&str, &[u8])> = resources.iter().map(|(n, d)| (&n[..], &d[..])).collect();
    let mut extra: Vec<(&str, &str)> = [
        ("name", &manifest.name),
        ("description", &manifest.description),
        ("author", &manifest.author),
        ("type", &manifest.kind),
        ("min_os", &manifest.min_nanoos),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(k, v)| (k, v.as_str()))
    .collect();
    let permissions = manifest.permissions.join(" ");
    if !permissions.is_empty() {
        extra.push(("permissions", &permissions));
    }
    let data = apkg::build_with(
        &manifest.id,
        version,
        &manifest.modules.join(" "),
        &extra,
        &programs,
        &resources,
    );
    verify(&data)?;
    Ok((format!("{}_{version}.nano", manifest.id), data))
}

/// `package` escrito en `dist/`.
pub fn write_package(project: &Path, target: Option<&str>) -> Result<PathBuf, String> {
    let (file, data) = package(project, target, None)?;
    let folder = project.join("dist");
    let path = folder.join(file);
    fs::create_dir_all(&folder)
        .and_then(|()| fs::write(&path, data))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Manifiesto, ejecutables y, si existe, el paquete de `dist/`. Devuelve lo
/// comprobado.
pub fn validate(project: &Path) -> Result<Vec<String>, String> {
    let manifest = load(project)?;
    let mut report = vec![format!("nano.toml: {} {}", manifest.id, manifest.version)];
    let name = binary_name(project)?;
    let mut errors = Vec::new();
    for &arch in &manifest.arch {
        let &(_, _, machine) = ARCHES.iter().find(|a| a.0 == arch).ok_or(arch)?;
        let path = binary(project, &name, arch)?;
        match fs::read(&path) {
            Err(e) => errors.push(format!("{}: {e}", path.display())),
            Ok(data) => match exec::check(&data, machine) {
                Ok(_) => report.push(format!("{arch}: {} bytes", data.len())),
                Err(e) => errors.push(format!("{arch}: {e}")),
            },
        }
    }
    resources(project, &manifest)
        .map_err(|e| errors.push(e))
        .ok();
    let file = format!("{}_{}.nano", manifest.id, manifest.version);
    let path = project.join("dist").join(&file);
    if let Ok(data) = fs::read(&path) {
        match verify(&data) {
            Ok(arches) => report.push(format!("dist/{file}: {}", arches.join(" "))),
            Err(e) => errors.push(format!("dist/{file}: {e}")),
        }
    } else {
        report.push(format!(
            "dist/{file}: {}",
            tr!("not packaged yet", "sin empaquetar todavía")
        ));
    }
    match errors.is_empty() {
        true => Ok(report),
        false => Err(errors.join("\n")),
    }
}

/// Compila, empaqueta, copia a un disco nuevo y arranca Nano OS en QEMU con él.
pub fn run(project: &Path, target: Option<&str>) -> Result<(), String> {
    let manifest = load(project)?;
    let arch = match target {
        Some(t) => targets(&manifest, Some(t))?[0],
        None => *manifest.arch.first().ok_or("arch")?,
    };
    build(project, Some(arch))?;
    let package = write_package(project, Some(arch))?;
    let package = std::path::absolute(&package).map_err(|e| e.to_string())?;
    let disk = package.with_file_name("run.img");
    let _ = fs::remove_file(&disk);
    let xtask = |args: &[&std::ffi::OsStr]| {
        let status = Command::new("cargo")
            .arg("xtask")
            .args(args)
            .current_dir(sdk_root())
            .status()
            .map_err(|e| format!("cargo xtask: {e}"))?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| String::from("cargo xtask"))
    };
    let o = |s: &'static str| std::ffi::OsStr::new(s);
    xtask(&[o("app"), o("put"), package.as_os_str(), disk.as_os_str()])?;
    let file = package.file_name().unwrap_or_default().to_string_lossy();
    println!(
        "\n{}\n  nano install /0/{file}\n  nano run {}\n",
        tr!(
            "In the Nano OS terminal type:",
            "En la terminal de Nano OS escribe:"
        ),
        manifest.id
    );
    xtask(&[o("app"), o("run"), o(arch), disk.as_os_str()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("nano-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn creates_every_template_with_a_valid_manifest() {
        let root = folder("new");
        for kind in apkg::TYPES {
            let project = new::create(&root, &format!("demo-{kind}"), kind).unwrap();
            let manifest = load(&project).unwrap();
            assert_eq!(
                (manifest.id.as_str(), manifest.kind.as_str()),
                (&*format!("demo-{kind}"), *kind)
            );
            assert_eq!(binary_name(&project).unwrap(), format!("demo-{kind}"));
            assert!(validate(&project).is_err(), "sin compilar no vale");
        }
        assert!(new::create(&root, "demo-console", "console").is_err());
        assert!(new::create(&root, "../x", "console").is_err());
        assert!(new::create(&root, "ok", "web").is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_damaged_packages_and_outside_resources() {
        assert!(verify(b"text").is_err());
        let root = folder("res");
        let project = new::create(&root, "demo", "console").unwrap();
        let mut manifest = load(&project).unwrap();
        manifest.resources = vec!["../x".into()];
        assert!(resources(&project, &manifest).is_err());
        fs::write(project.join("assets").join("a.txt"), "a").unwrap();
        manifest.resources = vec!["assets".into()];
        let found = resources(&project, &manifest).unwrap();
        assert_eq!(found, [("assets/a.txt".to_string(), b"a".to_vec())]);
        fs::remove_dir_all(root).unwrap();
    }
}
