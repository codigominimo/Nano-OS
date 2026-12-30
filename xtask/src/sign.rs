//! Firma de paquetes. Sin `NANO_SIGNING_KEY` (archivo de 32 bytes) se usa una
//! clave de desarrollo pública: sirve para probar, no para distribuir.

use ed25519_dalek::{Signer, SigningKey};
use nano_kernel::apkg;
use nano_kernel::module::Version;
use nano_kernel::package::{ARCH_X86_64, ARCH_X86_64_DRIVER, MAGIC};
use std::{env, fs};

const DEVELOPMENT_SEED: [u8; 32] = *b"nano-os-clave-de-desarrollo-0001";

pub fn key() -> Result<SigningKey, String> {
    let Some(path) = env::var_os("NANO_SIGNING_KEY") else {
        return Ok(SigningKey::from_bytes(&DEVELOPMENT_SEED));
    };
    let bytes = fs::read(&path).map_err(|e| format!("NANO_SIGNING_KEY: {e}"))?;
    let seed = bytes
        .try_into()
        .map_err(|_| "NANO_SIGNING_KEY debe medir 32 bytes")?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Clave pública en hexadecimal, para fijarla en el kernel.
pub fn public_hex(key: &SigningKey) -> String {
    let bytes = key.verifying_key().to_bytes();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Un paquete `.nano` o un ejecutable suelto, con la firma del sistema.
pub fn application(key: &SigningKey, data: Vec<u8>) -> Vec<u8> {
    let signature = key.sign(&apkg::signed_message(&data)).to_bytes();
    apkg::seal(data, &signature)
}

/// Un paquete en el formato de `nano_kernel::package`.
pub fn package(key: &SigningKey, name: &str, data: &[u8]) -> Vec<u8> {
    signed(key, name, Version(0, 1, 0), ARCH_X86_64, data)
}

/// El paquete de un controlador para el kernel.
pub fn driver(key: &SigningKey, name: &str, version: Version, data: &[u8]) -> Vec<u8> {
    signed(key, name, version, ARCH_X86_64_DRIVER, data)
}

/// Como `driver`, para otra arquitectura (`ARCH_*_DRIVER`).
pub fn driver_for(
    key: &SigningKey,
    name: &str,
    version: Version,
    arch: u16,
    data: &[u8],
) -> Vec<u8> {
    signed(key, name, version, arch, data)
}

fn signed(key: &SigningKey, name: &str, version: Version, arch: u16, data: &[u8]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let mut field = [0; 16];
    field[..name.len()].copy_from_slice(name.as_bytes());
    out.extend(field);
    for part in [version.0, version.1, version.2, arch] {
        out.extend(part.to_le_bytes());
    }
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    let signature = key.sign(&out).to_bytes();
    out.extend(signature);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::Signature;
    use nano_kernel::package::{Reason, read_all};

    #[test]
    fn the_kernel_accepts_only_intact_packages_from_this_key() {
        let key = SigningKey::from_bytes(&DEVELOPMENT_SEED);
        let public = key.verifying_key();
        let verify = |data: &[u8], signature: &[u8; 64]| {
            public
                .verify_strict(data, &Signature::from_bytes(signature))
                .is_ok()
        };
        let good = package(&key, "uno", b"abc");
        assert!(read_all(&good, verify)[0].is_ok());

        let mut altered = good.clone();
        altered[36] ^= 1;
        let foreign = package(&SigningKey::from_bytes(&[7; 32]), "uno", b"abc");
        for bad in [altered, foreign] {
            let found = read_all(&bad, verify);
            assert!(matches!(&found[0], Err(e) if e.reason == Reason::Signature));
        }
    }
}
