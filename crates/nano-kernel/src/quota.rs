//! security-dos: cuotas de memoria y CPU por aplicación. No hay ninguna salvo
//! la que un administrador escriba en `/N/etc/security`:
//!
//! ```text
//! quota.<aplicación>.memory = <KiB>
//! quota.<aplicación>.cpu = <segundos de CPU>
//! ```
//!
//! `*` vale para todas; lo que nombra a una aplicación manda sobre `*`.

use crate::files::Files;
use alloc::{format, string::String};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quota {
    /// Bytes: marcos propios, con tablas y pila.
    pub memory: Option<u64>,
    pub cpu_seconds: Option<u64>,
}

/// Las líneas que no se entienden se ignoran.
pub fn parse(policy: &str, app: &str) -> Quota {
    let find = |what: &str| {
        let of = |name: &str| {
            let wanted = format!("quota.{name}.{what}");
            policy
                .lines()
                .filter_map(|line| line.split_once('='))
                .filter(|(key, _)| key.trim() == wanted)
                .filter_map(|(_, value)| value.trim().parse::<u64>().ok())
                .next_back()
        };
        of(app).or_else(|| of("*"))
    };
    Quota {
        memory: find("memory").map(|kib| kib.saturating_mul(1024)),
        cpu_seconds: find("cpu"),
    }
}

/// La cuota de la aplicación que se lanza como `program`, un nombre o una ruta.
pub fn of(files: &mut Files, program: &str) -> Quota {
    let app = program.rsplit('/').next().unwrap_or(program);
    let Some(volume) = (0..files.volume_count()).find(|&n| files.holds_system(n)) else {
        return Quota::default();
    };
    let path = format!("/{volume}/etc/security");
    let data = files
        .as_root(|files| files.whole(&path))
        .unwrap_or_default();
    parse(&String::from_utf8_lossy(&data), app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_written_limits() {
        assert_eq!(parse("", "calc"), Quota::default());
        let policy = "# x\nquota.*.cpu = 5\nquota.calc.memory=64\nquota.calc.cpu = 1\nbad";
        let calc = parse(policy, "calc");
        assert_eq!((calc.memory, calc.cpu_seconds), (Some(64 << 10), Some(1)));
        let other = parse(policy, "other");
        assert_eq!((other.memory, other.cpu_seconds), (None, Some(5)));
        assert_eq!(parse("quota.calc.memory = lots", "calc"), Quota::default());
    }

    #[test]
    fn the_policy_is_read_from_the_system_volume() {
        let mut disk = crate::fat32::tests::Ram(alloc::vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(alloc::vec![alloc::boxed::Box::new(disk)]);
        assert_eq!(of(&mut files, "calc"), Quota::default());
        files.mkdir("/0/etc").unwrap();
        files
            .save("/0/etc/security", b"quota.calc.cpu = 2\n")
            .unwrap();
        assert_eq!(of(&mut files, "/0/bin/calc").cpu_seconds, Some(2));
    }
}
