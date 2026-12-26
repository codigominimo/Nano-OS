//! TLS del repositorio de desarrollo. El kernel solo mira la clave pública, así
//! que el certificado es el mínimo que acepta el servidor. Sin `NANO_TLS_KEY`
//! (archivo de 32 bytes) se usa una clave de desarrollo pública: sirve para
//! probar, no para distribuir.

use p256::SecretKey;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use p256::pkcs8::EncodePrivateKey;
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::sync::Arc;
use std::{env, fs};

const DEVELOPMENT_KEY: [u8; 32] = *b"nano-os-clave-tls-de-desarrollo1";

fn secret() -> Result<SecretKey, String> {
    let bytes = match env::var_os("NANO_TLS_KEY") {
        Some(path) => fs::read(path).map_err(|e| format!("NANO_TLS_KEY: {e}"))?,
        None => DEVELOPMENT_KEY.to_vec(),
    };
    if bytes.len() != 32 {
        return Err("NANO_TLS_KEY debe medir 32 bytes".into());
    }
    SecretKey::from_slice(&bytes).map_err(|_| "NANO_TLS_KEY no es una clave P-256".into())
}

fn point(key: &SecretKey) -> Vec<u8> {
    let key = SigningKey::from(key);
    key.verifying_key()
        .to_encoded_point(false)
        .as_bytes()
        .to_vec()
}

/// Clave pública en hexadecimal, para fijarla en el kernel.
pub fn public_hex() -> Result<String, String> {
    Ok(point(&secret()?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Un elemento DER.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let length = body.len();
    let mut out = vec![tag];
    match length {
        0..128 => out.push(length as u8),
        128..256 => out.extend([0x81, length as u8]),
        _ => out.extend([0x82, (length >> 8) as u8, length as u8]),
    }
    out.extend(body);
    out
}

/// Certificado autofirmado de nombre `nano`.
fn certificate(key: &SecretKey) -> Vec<u8> {
    const ECDSA_SHA256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
    const EC_PUBLIC_KEY: &[u8] = &[0x06, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
    const PRIME256V1: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
    const COMMON_NAME: &[u8] = &[0x06, 3, 0x55, 4, 3];
    let algorithm = der(0x30, &[ECDSA_SHA256]);
    let name = der(
        0x30,
        &[&der(
            0x31,
            &[&der(0x30, &[COMMON_NAME, &der(0x0c, &[b"nano"])])],
        )],
    );
    let validity = der(
        0x30,
        &[
            &der(0x17, &[b"250101000000Z"]),
            &der(0x18, &[b"99991231235959Z"]),
        ],
    );
    let public = der(
        0x30,
        &[
            &der(0x30, &[EC_PUBLIC_KEY, PRIME256V1]),
            &der(0x03, &[&[0], &point(key)]),
        ],
    );
    let body = der(
        0x30,
        &[
            &der(0xa0, &[&der(0x02, &[&[2]])]),
            &der(0x02, &[&[1]]),
            &algorithm,
            &name,
            &validity,
            &name,
            &public,
        ],
    );
    let signature: Signature = SigningKey::from(key).sign(&body);
    let signature = der(0x03, &[&[0], signature.to_der().as_bytes()]);
    der(0x30, &[&body, &algorithm, &signature])
}

/// Configuración del servidor: solo TLS 1.3.
pub fn server() -> Result<Arc<ServerConfig>, String> {
    config(secret()?)
}

/// Un servidor con una clave que ningún kernel tiene fijada.
pub fn impostor() -> Result<Arc<ServerConfig>, String> {
    config(SecretKey::from_slice(&[7; 32]).map_err(|e| e.to_string())?)
}

fn config(key: SecretKey) -> Result<Arc<ServerConfig>, String> {
    let pkcs8 = key.to_pkcs8_der().map_err(|e| e.to_string())?;
    let config = ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(certificate(&key))],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8.as_bytes().to_vec())),
        )
        .map_err(|e| format!("TLS: {e}"))?;
    Ok(Arc::new(config))
}
