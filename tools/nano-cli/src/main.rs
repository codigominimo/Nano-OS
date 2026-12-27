use nano_abi::tr;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "nano new <name> [--template console|desktop|service|game]
nano build    [--target x86_64|aarch64|riscv64]
nano package  [--target ...]
nano validate [file.nano]
nano run      [--target ...]";

fn command(args: &[String]) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let here = Path::new(".");
    let target = match args.get(1..) {
        Some([]) => None,
        Some(["--target", target]) => Some(*target),
        _ => Some(""),
    };
    match args.as_slice() {
        ["new", name] => new(name, "console"),
        ["new", name, "--template", kind] => new(name, kind),
        ["validate"] => {
            for line in nano_cli::validate(here)? {
                println!("ok {line}");
            }
            Ok(())
        }
        ["validate", file] => {
            let data = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            let arches = nano_cli::verify(&data).map_err(|e| format!("{file}: {e}"))?;
            println!("ok {file}: {}", arches.join(" "));
            Ok(())
        }
        _ if target == Some("") => Err(USAGE.into()),
        ["build", ..] => {
            for path in nano_cli::build(here, target)? {
                println!("{}", path.display());
            }
            Ok(())
        }
        // Compila antes: así nunca se empaqueta un ejecutable viejo.
        ["package", ..] => {
            nano_cli::build(here, target)?;
            let path = nano_cli::write_package(here, target)?;
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            println!("{} ({size} bytes)", path.display());
            Ok(())
        }
        ["run", ..] => nano_cli::run(here, target),
        _ => Err(USAGE.into()),
    }
}

fn new(name: &str, kind: &str) -> Result<(), String> {
    let path = nano_cli::new::create(Path::new("."), name, kind)?;
    println!(
        "{}: {}\n  cd {name}\n  nano package",
        tr!("created", "creado"),
        path.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match command(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("nano: {message}");
            ExitCode::FAILURE
        }
    }
}
