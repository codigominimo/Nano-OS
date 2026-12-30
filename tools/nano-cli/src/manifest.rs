//! `nano.toml`: un subconjunto de TOML, una clave por línea, con texto, enteros
//! y listas de textos.

use nano_abi::{APP_ABI, tr};
use nano_pkg::apkg;

/// La versión del formato de `nano.toml`.
pub const FORMAT: &str = "1";
pub const ARCHES: [(&str, &str, u16); 3] = [
    ("x86_64", "x86_64-unknown-none", nano_pkg::elf::X86_64),
    (
        "arm64",
        "aarch64-unknown-none-softfloat",
        nano_pkg::elf::AARCH64,
    ),
    (
        "riscv64",
        "riscv64imac-unknown-none-elf",
        nano_pkg::elf::RISCV,
    ),
];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub version: String,
    pub min_nanoos: String,
    pub kind: String,
    pub arch: Vec<&'static str>,
    pub modules: Vec<String>,
    pub resources: Vec<String>,
    pub permissions: Vec<String>,
}

/// El nombre de arquitectura del paquete; admite `aarch64` por `arm64`.
pub fn arch(name: &str) -> Option<&'static str> {
    let name = if name == "aarch64" { "arm64" } else { name };
    ARCHES.iter().find(|a| a.0 == name).map(|a| a.0)
}

enum Value {
    Text(String),
    List(Vec<String>),
}

/// Un texto entre comillas y lo que queda detrás.
fn quoted(text: &str) -> Option<(String, &str)> {
    let mut characters = text.strip_prefix('"')?.char_indices();
    let mut value = String::new();
    while let Some((at, c)) = characters.next() {
        match c {
            '"' => return Some((value, &text[at + 2..])),
            '\\' => match characters.next()?.1 {
                c @ ('"' | '\\') => value.push(c),
                _ => return None,
            },
            c if c.is_control() => return None,
            c => value.push(c),
        }
    }
    None
}

fn value(text: &str) -> Option<Value> {
    let ends = |rest: &str| {
        let rest = rest.trim_start();
        rest.is_empty() || rest.starts_with('#')
    };
    if let Some(mut rest) = text.strip_prefix('[') {
        let mut list = Vec::new();
        loop {
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix(']') {
                return ends(after).then_some(Value::List(list));
            }
            let (item, after) = quoted(rest)?;
            list.push(item);
            rest = after.trim_start();
            rest = match rest.strip_prefix(',') {
                Some(after) => after,
                None if rest.starts_with(']') => rest,
                None => return None,
            };
        }
    }
    if text.starts_with('"') {
        let (value, rest) = quoted(text)?;
        return ends(rest).then_some(Value::Text(value));
    }
    let number = text.split('#').next()?.trim();
    number.parse::<u32>().ok()?;
    Some(Value::Text(number.into()))
}

/// Lee y comprueba el manifiesto. Devuelve todos los errores a la vez.
pub fn parse(text: &str) -> Result<Manifest, Vec<String>> {
    let mut errors = Vec::new();
    let mut manifest = Manifest::default();
    let (mut format, mut abi) = (String::new(), String::new());
    let mut arches = Vec::new();
    let mut runtimes = vec![String::from("native")];
    let mut seen: Vec<&str> = Vec::new();
    manifest.resources = vec!["assets".into()];
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = format!("nano.toml:{}", number + 1);
        let Some((key, raw)) = line.split_once('=') else {
            errors.push(format!(
                "{at}: {}",
                tr!("expected key = value", "se esperaba clave = valor")
            ));
            continue;
        };
        let key = key.trim();
        if seen.contains(&key) {
            errors.push(format!("{at}: {key}: {}", tr!("repeated", "repetida")));
            continue;
        }
        seen.push(key);
        let bad = || format!("{at}: {key}: {}", tr!("invalid value", "valor no válido"));
        let Some(value) = value(raw.trim()) else {
            errors.push(bad());
            continue;
        };
        let text_slot = match key {
            "manifest" => &mut format,
            "abi" => &mut abi,
            "id" => &mut manifest.id,
            "name" => &mut manifest.name,
            "description" => &mut manifest.description,
            "author" => &mut manifest.author,
            "version" => &mut manifest.version,
            "min_nanoos" => &mut manifest.min_nanoos,
            "type" => &mut manifest.kind,
            "arch" | "modules" | "runtimes" | "resources" | "permissions" => {
                let Value::List(list) = value else {
                    errors.push(bad());
                    continue;
                };
                match key {
                    "arch" => arches = list,
                    "modules" => manifest.modules = list,
                    "runtimes" => runtimes = list,
                    "resources" => manifest.resources = list,
                    _ => manifest.permissions = list,
                }
                continue;
            }
            _ => {
                errors.push(format!(
                    "{at}: {key}: {}",
                    tr!("unknown key", "clave desconocida")
                ));
                continue;
            }
        };
        match value {
            Value::Text(value) => *text_slot = value,
            Value::List(_) => errors.push(bad()),
        }
    }
    let mut check = |ok: bool, message: String| {
        if !ok {
            errors.push(message);
        }
    };
    check(
        format == FORMAT,
        format!("manifest = {FORMAT}: {}", tr!("required", "obligatorio")),
    );
    check(
        apkg::valid_id(&manifest.id),
        format!(
            "id \"{}\": {}",
            manifest.id,
            tr!(
                "use lowercase letters, digits, '-' and '.'",
                "usa minúsculas, cifras, '-' y '.'"
            )
        ),
    );
    check(
        apkg::parse_version(&manifest.version).is_some(),
        format!("version \"{}\": x.y.z", manifest.version),
    );
    let min = &manifest.min_nanoos;
    check(
        min.is_empty()
            || apkg::parse_version(min)
                .is_some_and(|v| Some(v) <= apkg::parse_version(apkg::OS_VERSION)),
        format!("min_nanoos \"{min}\": x.y.z <= {}", apkg::OS_VERSION),
    );
    check(
        abi == APP_ABI.to_string(),
        format!(
            "abi = {abi}: {} {APP_ABI}",
            tr!("this SDK builds ABI", "este SDK compila la ABI")
        ),
    );
    if manifest.kind.is_empty() {
        manifest.kind = "console".into();
    }
    check(
        apkg::TYPES.contains(&manifest.kind.as_str()),
        format!("type \"{}\": {}", manifest.kind, apkg::TYPES.join(", ")),
    );
    check(
        !arches.is_empty(),
        format!("arch: {}", tr!("required", "obligatorio")),
    );
    for name in &arches {
        let found = arch(name);
        check(
            found.is_some(),
            format!("arch \"{name}\": x86_64, arm64, riscv64"),
        );
        manifest.arch.extend(found);
    }
    for module in &manifest.modules {
        check(
            apkg::PROVIDED.contains(&module.as_str()),
            format!(
                "modules \"{module}\": {} {}",
                tr!("Nano OS only offers", "Nano OS solo ofrece"),
                apkg::PROVIDED.join(", ")
            ),
        );
    }
    check(
        runtimes == ["native"],
        format!(
            "runtimes: {}",
            tr!("only \"native\" exists", "solo existe \"native\"")
        ),
    );
    for permission in &manifest.permissions {
        check(
            apkg::PERMISSIONS.contains(&permission.as_str()),
            format!(
                "permissions \"{permission}\": {}",
                apkg::PERMISSIONS.join(", ")
            ),
        );
    }
    match errors.is_empty() {
        true => Ok(manifest),
        false => Err(errors),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "manifest = 1\nid = \"demo\" # id\nversion = \"1.0.0\"\nabi = 4\n\
                        arch = [\"x86_64\", \"aarch64\"]\nauthor = \"A \\\"B\\\"\"\n";

    #[test]
    fn reads_a_manifest() {
        let manifest = parse(GOOD).unwrap();
        assert_eq!(manifest.arch, ["x86_64", "arm64"]);
        assert_eq!(manifest.author, "A \"B\"");
        assert_eq!(manifest.kind, "console");
        assert_eq!(manifest.resources, ["assets"]);
    }

    #[test]
    fn reports_every_problem() {
        let text = "manifest = 1\nid = \"Demo\"\nversion = \"1\"\nabi = 1\n\
                    arch = [\"mips\"]\npermissions = [\"net\"]\ncolor = \"red\"\n";
        let errors = parse(text).unwrap_err().join("\n");
        for wanted in ["id", "version", "abi", "mips", "net", "color"] {
            assert!(errors.contains(wanted), "{wanted}: {errors}");
        }
        assert!(parse("id = [\"a\"").is_err());
    }
}
