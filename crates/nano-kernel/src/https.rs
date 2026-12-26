//! `GET` por TLS 1.3 con la clave del servidor fijada al compilar. No se miran
//! certificados: el servidor ha de demostrar que tiene la clave privada.

use crate::entropy;
use crate::net::Nic;
use crate::net_client::{self, Cause, Endpoint, FetchError};
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;
use embedded_tls::blocking::{
    Aes128GcmSha256, CertificateRef, CertificateVerifyRef, CryptoProvider, TlsCipherSuite,
    TlsConfig, TlsConnection, TlsContext, TlsError, TlsVerifier,
};
use embedded_tls::{CryptoRngCore, SignatureScheme};
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

/// El registro TLS más grande posible.
const RECORD_IN: usize = 16640;
const RECORD_OUT: usize = 4096;

struct Pinned<'a> {
    /// Punto P-256 sin comprimir (65 bytes).
    key: &'a [u8],
    transcript: Option<Sha256>,
}

impl TlsVerifier<Aes128GcmSha256> for Pinned<'_> {
    fn set_hostname_verification(&mut self, _hostname: &str) -> Result<(), TlsError> {
        Ok(())
    }

    fn verify_certificate(
        &mut self,
        transcript: &<Aes128GcmSha256 as TlsCipherSuite>::Hash,
        _cert: CertificateRef,
    ) -> Result<(), TlsError> {
        self.transcript = Some(transcript.clone());
        Ok(())
    }

    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        let transcript = self.transcript.take().ok_or(TlsError::InvalidSignature)?;
        if !matches!(
            verify.signature_scheme,
            SignatureScheme::EcdsaSecp256r1Sha256
        ) {
            return Err(TlsError::InvalidSignatureScheme);
        }
        // RFC 8446, 4.4.3.
        let mut message = vec![0x20; 64];
        message.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        message.extend_from_slice(&transcript.finalize());
        let key =
            VerifyingKey::from_sec1_bytes(self.key).map_err(|_| TlsError::InvalidSignature)?;
        let signature =
            Signature::from_der(verify.signature).map_err(|_| TlsError::InvalidSignature)?;
        key.verify(&message, &signature)
            .map_err(|_| TlsError::InvalidSignature)
    }
}

struct Provider<'a> {
    rng: entropy::Rng,
    pinned: Pinned<'a>,
}

impl CryptoProvider for Provider<'_> {
    type CipherSuite = Aes128GcmSha256;
    type Signature = Vec<u8>;

    fn rng(&mut self) -> impl CryptoRngCore {
        &mut self.rng
    }

    // Si devolviera error, la biblioteca seguiría sin verificar.
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> {
        Ok(&mut self.pinned)
    }
}

/// Como `net_client::get`, cifrado y contra el servidor cuya clave es `pin`.
pub fn get(
    nic: &mut dyn Nic,
    to: &Endpoint,
    local_port: u16,
    path: &str,
    out: &mut [u8],
    clock: &mut dyn FnMut() -> u64,
    pin: &[u8],
) -> Result<Range<usize>, FetchError> {
    if !entropy::ready() {
        return Err(FetchError::NoEntropy);
    }
    let stream = net_client::connect(nic, to, local_port, clock)?;
    let mut incoming = vec![0; RECORD_IN];
    let mut outgoing = vec![0; RECORD_OUT];
    let mut tls = TlsConnection::<_, Aes128GcmSha256>::new(stream, &mut incoming, &mut outgoing);
    let config = TlsConfig::new();
    let provider = Provider {
        rng: entropy::Rng,
        pinned: Pinned {
            key: pin,
            transcript: None,
        },
    };
    tls.open(TlsContext::new(&config, provider))
        .map_err(|error| FetchError::Tls(Cause(error)))?;
    let result = net_client::request(&mut tls, path, out);
    // El cierre ordenado es cortesía: la longitud ya se ha comprobado.
    if let Ok(stream) = tls.close() {
        stream.close();
    }
    result
}

/// La clave fijada, de su forma hexadecimal.
pub fn pin(hex: &str) -> Option<[u8; 65]> {
    let digit = |b: u8| char::from(b).to_digit(16);
    let mut key = [0; 65];
    if hex.len() != 130 {
        return None;
    }
    for (byte, pair) in key.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(key)
}
