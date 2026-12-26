//! Macromódulos: listas declarativas de paquetes. Lo compartido se instala una
//! vez y se conserva mientras algún macromódulo instalado lo necesite.

use alloc::vec::Vec;

pub struct Profile {
    pub name: &'static str,
    pub packages: &'static [&'static str],
}

pub const PROFILES: [Profile; 4] = [
    Profile {
        name: "ai",
        packages: &["logger", "storyteller"],
    },
    Profile {
        name: "desktop",
        packages: &["logger", "desktop"],
    },
    Profile {
        name: "server",
        packages: &["logger", "httpd"],
    },
    Profile {
        name: "monitor",
        packages: &["logger", "beacon"],
    },
];

/// Orden de arranque. `logger` va primero: los demás lo llaman como proceso 1.
const ORDER: [&str; 5] = ["logger", "httpd", "beacon", "storyteller", "desktop"];

/// Nombres separados por espacios; `None` si alguno no existe.
pub fn parse(text: &[u8]) -> Option<Vec<&'static str>> {
    let mut names = Vec::new();
    for word in text
        .split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty())
    {
        let profile = PROFILES.iter().find(|p| p.name.as_bytes() == word)?;
        if !names.contains(&profile.name) {
            names.push(profile.name);
        }
    }
    Some(names)
}

/// Paquetes que necesitan los macromódulos dados, sin repetir.
pub fn packages(selected: &[&str]) -> Vec<&'static str> {
    let needs = |package| {
        PROFILES
            .iter()
            .any(|p| selected.contains(&p.name) && p.packages.contains(&package))
    };
    ORDER.into_iter().filter(|&p| needs(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_packages_appear_once_and_survive_removal() {
        let both = parse(b"monitor server monitor").unwrap();
        assert_eq!(both, ["monitor", "server"]);
        assert_eq!(packages(&both), ["logger", "httpd", "beacon"]);
        assert_eq!(packages(&["server"]), ["logger", "httpd"]);
        assert!(packages(&[]).is_empty());
        assert_eq!(parse(b"server otro"), None);
    }

    #[test]
    fn every_package_has_a_boot_position() {
        for profile in &PROFILES {
            assert!(profile.packages.iter().all(|p| ORDER.contains(p)));
        }
    }
}
