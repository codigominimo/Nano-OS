//! security-vault: secretos de cada usuario, cifrados con AES-256-GCM con una
//! clave que sale de una contraseña y no se guarda. Sin ella no se recupera nada.
//!
//! El archivo `/N/nano/<usuario>.vault` lleva marca, sal, `nonce` y el texto
//! cifrado; la marca y el usuario van autenticados, así que no se puede cambiar
//! uno por otro.

use crate::files::Files;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;
use rand_core::RngCore;
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"NANOVLT1";
const SALT: usize = 16;
const NONCE: usize = 12;
/// Vueltas para sacar la clave: encarecen probar contraseñas.
const ROUNDS: u32 = 100_000;
/// Lo más corta que puede ser la contraseña de un almacén nuevo.
pub const SHORTEST: usize = 8;

/// Qué se quiere hacer.
pub enum Order {
    List,
    Get(String),
    Set(String),
    Remove(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Contraseña equivocada o archivo alterado: no se distinguen.
    Locked,
    NoVault,
    NoDisk,
    NoRandom,
    Write,
}

impl Failure {
    pub fn explain(&self) -> &'static str {
        match self {
            Failure::Locked => tr!(
                "wrong password or damaged vault",
                "contraseña equivocada o almacén dañado"
            ),
            Failure::NoVault => tr!("there is no vault yet", "aún no hay almacén"),
            Failure::NoDisk => tr!("no disk to keep secrets", "no hay disco para secretos"),
            Failure::NoRandom => tr!("no hardware random source", "no hay fuente física de azar"),
            Failure::Write => tr!("could not write the vault", "no se pudo escribir"),
        }
    }
}

/// Nombre y valor de cada secreto.
pub type Secrets = Vec<(String, String)>;

/// Si `name` sirve para un secreto.
pub fn valid(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    !name.is_empty() && name.len() <= 64 && name.bytes().all(plain)
}

fn key(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut found = Sha256::digest([salt, password.as_bytes()].concat());
    for _ in 1..ROUNDS {
        found = Sha256::new()
            .chain_update(found)
            .chain_update(password)
            .chain_update(salt)
            .finalize();
    }
    found.into()
}

fn seal(owner: &str, password: &str, secrets: &Secrets) -> Option<Vec<u8>> {
    let mut random = [0; SALT + NONCE];
    crate::entropy::Rng.fill_bytes(&mut random);
    let (salt, nonce) = random.split_at(SALT);
    let text: String = secrets
        .iter()
        .map(|(name, value)| format!("{name}\t{value}\n"))
        .collect();
    let payload = Payload {
        msg: text.as_bytes(),
        aad: &[&MAGIC[..], owner.as_bytes()].concat(),
    };
    let cipher = Aes256Gcm::new(&key(password, salt).into());
    let sealed = cipher.encrypt(Nonce::from_slice(nonce), payload).ok()?;
    Some([&MAGIC[..], &random, &sealed].concat())
}

fn unseal(owner: &str, password: &str, data: &[u8]) -> Option<Secrets> {
    let data = data.strip_prefix(MAGIC)?;
    let (salt, data) = data.split_at_checked(SALT)?;
    let (nonce, sealed) = data.split_at_checked(NONCE)?;
    let payload = Payload {
        msg: sealed,
        aad: &[&MAGIC[..], owner.as_bytes()].concat(),
    };
    let cipher = Aes256Gcm::new(&key(password, salt).into());
    let text = cipher.decrypt(Nonce::from_slice(nonce), payload).ok()?;
    let lines = core::str::from_utf8(&text).ok()?.lines();
    Some(
        lines
            .filter_map(|line| line.split_once('\t'))
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
    )
}

/// El archivo del usuario actual.
fn path(files: &mut Files) -> Result<String, Failure> {
    let volume = (0..files.volume_count()).find(|&n| files.holds_system(n));
    let volume = volume.ok_or(Failure::NoDisk)?;
    Ok(format!("/{volume}/nano/{}.vault", files.user))
}

pub fn exists(files: &mut Files) -> bool {
    path(files).is_ok_and(|path| files.as_root(|files| files.stat(&path).is_ok()))
}

pub fn load(files: &mut Files, password: &str) -> Result<Secrets, Failure> {
    let path = path(files)?;
    let data = files.as_root(|files| files.whole(&path));
    let data = data.map_err(|_| Failure::NoVault)?;
    unseal(&files.user, password, &data).ok_or(Failure::Locked)
}

pub fn store(files: &mut Files, password: &str, secrets: &Secrets) -> Result<(), Failure> {
    if !crate::entropy::ready() {
        return Err(Failure::NoRandom);
    }
    let path = path(files)?;
    let data = seal(&files.user, password, secrets).ok_or(Failure::Write)?;
    files.as_root(|files| {
        let folder = path.rsplit_once('/').map_or("", |p| p.0);
        if files.stat(folder).is_err() {
            files.mkdir(folder).map_err(|_| Failure::Write)?;
        }
        files.save(&path, &data).map_err(|_| Failure::Write)
    })
}

/// Hace `order` con la contraseña dada; `value` solo lo usa `set`.
pub fn apply(
    files: &mut Files,
    order: &Order,
    password: &str,
    value: &str,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let mut secrets = match load(files, password) {
        Err(Failure::NoVault) if matches!(order, Order::Set(_)) => Secrets::new(),
        found => found?,
    };
    let missing = tr!("no such secret", "no existe ese secreto");
    match order {
        Order::List => {
            for (name, _) in &secrets {
                let _ = writeln!(out, "{name}");
            }
        }
        Order::Get(wanted) => {
            let _ = match secrets.iter().find(|s| s.0 == *wanted) {
                Some((_, value)) => writeln!(out, "{value}"),
                None => writeln!(out, "vault: {wanted}: {missing}"),
            };
        }
        Order::Set(name) => {
            secrets.retain(|s| s.0 != *name);
            secrets.push((name.clone(), value.into()));
            store(files, password, &secrets)?;
        }
        Order::Remove(name) => {
            let before = secrets.len();
            secrets.retain(|s| s.0 != *name);
            if secrets.len() == before {
                let _ = writeln!(out, "vault: {name}: {missing}");
            } else {
                store(files, password, &secrets)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_password_and_the_owner_open_it() {
        let secrets = alloc::vec![(String::from("wifi"), String::from("hunter2"))];
        let data = seal("ana", "correct horse", &secrets).unwrap();
        assert!(!data.windows(7).any(|w| w == b"hunter2"));
        assert_eq!(unseal("ana", "correct horse", &data), Some(secrets));
        assert_eq!(unseal("ana", "correct hors", &data), None);
        assert_eq!(unseal("eva", "correct horse", &data), None);
        for at in [0, 10, data.len() - 1] {
            let mut bad = data.clone();
            bad[at] ^= 1;
            assert_eq!(unseal("ana", "correct horse", &bad), None, "byte {at}");
        }
    }
}
