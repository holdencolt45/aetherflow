//! TLS certificate management: self-signed cert generation/loading, and
//! fingerprint pinning in both directions. The client pins the one server
//! it pairs with; the server accepts only clients whose certificate is
//! among its paired computers.

use anyhow::{Context, Result};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

/// Installs the default rustls crypto provider (ring) once per process.
/// Safe to call multiple times; ignores "already installed".
pub fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub struct CertManager {
    data_dir: PathBuf,
}

impl CertManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    pub fn cert_path(&self) -> PathBuf {
        self.data_dir.join("cert.pem")
    }

    fn key_path(&self) -> PathBuf {
        self.data_dir.join("key.pem")
    }

    /// Returns raw PEM bytes of our own certificate (for fingerprinting / pairing exchange).
    pub fn own_cert_pem(&self) -> Result<Vec<u8>> {
        Ok(fs::read(self.cert_path())?)
    }

    /// Loads certs from disk, generating a new self-signed identity on first run.
    pub fn get_or_create_identity(&self) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        if !self.data_dir.exists() {
            fs::create_dir_all(&self.data_dir)?;
        }

        if self.cert_path().exists() && self.key_path().exists() {
            return self.load_identity();
        }

        self.generate_and_save_identity()
    }

    fn generate_and_save_identity(&self) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let CertifiedKey { cert, key_pair } =
            generate_simple_self_signed(vec!["aetherflow.local".to_string()])
                .context("failed to generate self-signed certificate")?;

        fs::write(self.cert_path(), cert.pem())?;
        fs::write(self.key_path(), key_pair.serialize_pem())?;

        self.load_identity()
    }

    fn load_identity(&self) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let cert_bytes = fs::read(self.cert_path())?;
        let key_bytes = fs::read(self.key_path())?;

        let certs: Vec<CertificateDer<'static>> =
            rustls_pemfile::certs(&mut &cert_bytes[..])
                .collect::<Result<Vec<_>, _>>()
                .context("failed to parse cert.pem")?;

        let key = rustls_pemfile::private_key(&mut &key_bytes[..])
            .context("failed to parse key.pem")?
            .ok_or_else(|| anyhow::anyhow!("no private key found in key.pem"))?;

        Ok((certs, key))
    }

    /// Server config that requires a client certificate and accepts it
    /// only if its fingerprint is saved as a paired computer in this data
    /// directory. The list is read per handshake, so pairing takes effect
    /// without a restart.
    pub fn build_server_config(&self) -> Result<rustls::ServerConfig> {
        ensure_crypto_provider();
        let (certs, key) = self.get_or_create_identity()?;
        let verifier = PairedClientVerifier {
            pairs: crate::pairing::PairManager::new(self.data_dir.clone()),
        };
        let config = rustls::ServerConfig::builder()
            .with_client_cert_verifier(Arc::new(verifier))
            .with_single_cert(certs, key)?;
        Ok(config)
    }

    /// Builds a client config that trusts exactly one peer, identified by the
    /// SHA-256 fingerprint of its certificate (TOFU pairing model), and
    /// presents our own certificate so the peer can check we are paired.
    pub fn build_client_config(&self, expected_fingerprint: [u8; 32]) -> Result<rustls::ClientConfig> {
        ensure_crypto_provider();
        let (certs, key) = self.get_or_create_identity()?;
        let config = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(FingerprintVerifier { expected_fingerprint }))
            .with_client_auth_cert(certs, key)?;
        Ok(config)
    }
}

/// Computes the SHA-256 fingerprint of a DER-encoded certificate.
pub fn fingerprint_of(cert_der: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(cert_der);
    hasher.finalize().into()
}

/// Verifies the peer's certificate matches a pinned fingerprint (TOFU), rather
/// than validating against a CA chain. This is deliberate: AetherFlow peers
/// pair directly and pin the exact certificate seen during `aetherflow pair`.
#[derive(Debug)]
struct FingerprintVerifier {
    expected_fingerprint: [u8; 32],
}

impl rustls::client::danger::ServerCertVerifier for FingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let actual = fingerprint_of(end_entity.as_ref());
        if actual == self.expected_fingerprint {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "peer certificate fingerprint does not match pinned fingerprint".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Accepts a client only if its certificate fingerprint belongs to a
/// paired computer. Without this, anyone who reached the port would be
/// sent this machine's keyboard and mouse.
struct PairedClientVerifier {
    pairs: crate::pairing::PairManager,
}

impl std::fmt::Debug for PairedClientVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairedClientVerifier")
    }
}

impl rustls::server::danger::ClientCertVerifier for PairedClientVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        let actual = fingerprint_of(end_entity.as_ref());
        if self.pairs.paired_fingerprints().contains(&actual) {
            Ok(rustls::server::danger::ClientCertVerified::assertion())
        } else {
            tracing::warn!(
                "refused a computer that is not paired (key {}…)",
                hex::encode(&actual[..8])
            );
            // Sends the peer an access_denied alert it can explain.
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_reloads_identity() {
        let dir = std::env::temp_dir().join(format!("aetherflow-test-{}", std::process::id()));
        let mgr = CertManager::new(dir.clone());

        let (certs1, _) = mgr.get_or_create_identity().unwrap();
        assert!(!certs1.is_empty());

        // Second call should load the same cert, not regenerate.
        let (certs2, _) = mgr.get_or_create_identity().unwrap();
        assert_eq!(certs1[0].as_ref(), certs2[0].as_ref());

        let _ = fs::remove_dir_all(&dir);
    }
}
