//! `nano new`: un proyecto independiente que depende del SDK por ruta.

use crate::sdk_root;
use nano_abi::{APP_ABI, tr};
use nano_pkg::apkg;
use std::fs;
use std::path::{Path, PathBuf};

fn template(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "console" => (
            include_str!("../templates/console.rs"),
            include_str!("../templates/console.md"),
        ),
        "desktop" => (
            include_str!("../templates/desktop.rs"),
            include_str!("../templates/desktop.md"),
        ),
        "service" => (
            include_str!("../templates/service.rs"),
            include_str!("../templates/service.md"),
        ),
        "game" => (
            include_str!("../templates/game.rs"),
            include_str!("../templates/game.md"),
        ),
        _ => return None,
    })
}

pub fn create(parent: &Path, name: &str, kind: &str) -> Result<PathBuf, String> {
    let (main, readme) =
        template(kind).ok_or_else(|| format!("--template {kind}: {}", apkg::TYPES.join(", ")))?;
    let starts = name.starts_with(|c: char| c.is_ascii_lowercase());
    if !starts || !apkg::valid_id(name) || name.contains('.') {
        return Err(format!(
            "{name}: {}",
            tr!(
                "start with a letter; lowercase letters, digits and '-'",
                "empieza por letra; minúsculas, cifras y '-'"
            )
        ));
    }
    let project = parent.join(name);
    if project.exists() {
        return Err(format!(
            "{}: {}",
            project.display(),
            tr!("already exists", "ya existe")
        ));
    }
    let sdk = sdk_root().join("sdk").join("nano-sdk");
    if !sdk.join("Cargo.toml").is_file() {
        return Err(format!("{}: NANO_SDK_DIR", sdk.display()));
    }
    let sdk = sdk.display().to_string().replace('\\', "/");
    let cargo = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
         [dependencies]\nnano-sdk = {{ path = '{sdk}' }}\n\n\
         [profile.release]\npanic = \"abort\"\nlto = true\ncodegen-units = 1\n\
         opt-level = \"s\"\nstrip = true\n\n\
         # Proyecto independiente, aunque se cree dentro de otro workspace.\n[workspace]\n"
    );
    let manifest = format!(
        "manifest = 1\nid = \"{name}\"\nname = \"{name}\"\ndescription = \"\"\nauthor = \"\"\n\
         version = \"0.1.0\"\ntype = \"{kind}\"\nmin_nanoos = \"{}\"\nabi = {APP_ABI}\n\
         arch = [\"x86_64\", \"arm64\", \"riscv64\"]\nmodules = [\"console\"]\n\
         runtimes = [\"native\"]\nresources = [\"assets\"]\npermissions = []\n",
        apkg::OS_VERSION
    );
    let files = [
        ("Cargo.toml", cargo.as_str()),
        ("nano.toml", &manifest),
        ("build.rs", include_str!("../templates/build.rs.txt")),
        (".gitignore", "target/\ndist/\n"),
        ("src/main.rs", main),
        ("assets/.gitkeep", ""),
        ("README.md", &readme.replace("{name}", name)),
    ];
    for (file, content) in files {
        let path = project.join(file);
        let folder = path.parent().unwrap_or(&project);
        fs::create_dir_all(folder)
            .and_then(|()| fs::write(&path, content))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(project)
}
