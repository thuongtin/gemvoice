//! The listener's identity: a self-signed ECDSA P-384 certificate made on
//! first use and kept with its key (owner-only) in the data folder. No CA
//! vouches for it; the phone learns its SHA-256 from the pairing QR code
//! and accepts only that certificate, so the link is encrypted and the
//! phone knows it reached this Mac on any network.

use std::path::Path;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use super::code::sha256_hex;

const CERT_FILE: &str = "phone-link-cert.der";
const KEY_FILE: &str = "phone-link-key.der";

/// The certificate (DER), its key (PKCS#8 DER) and the fingerprint.
pub struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
    pub fingerprint: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity").field("fingerprint", &self.fingerprint).finish_non_exhaustive()
    }
}

impl Identity {
    /// Makes a new identity.
    pub fn generate() -> Result<Identity, String> {
        let made = rcgen::generate_simple_self_signed(vec!["gemvoice.local".to_owned()])
            .map_err(|_| "could not make the phone link certificate".to_string())?;
        let cert = made.cert.der().to_vec();
        Ok(Identity { fingerprint: sha256_hex(&cert), cert, key: made.signing_key.serialize_der() })
    }

    /// The identity saved in `dir`, made and saved there when missing.
    pub fn load_or_create(dir: &Path) -> Result<Identity, String> {
        let (cert_path, key_path) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
        if let (Ok(cert), Ok(key)) = (std::fs::read(&cert_path), std::fs::read(&key_path))
            && !cert.is_empty()
            && !key.is_empty()
        {
            let identity = Identity { fingerprint: sha256_hex(&cert), cert, key };
            if identity.server_config().is_ok() {
                return Ok(identity);
            }
        }
        let identity = Identity::generate()?;
        let save = |path: &Path, bytes: &[u8]| {
            super::write_private(path, bytes)
                .map_err(|e| format!("could not save the phone link certificate: {}", e.kind()))
        };
        save(&key_path, &identity.key)?;
        save(&cert_path, &identity.cert)?;
        Ok(identity)
    }

    /// The rustls server side (aws-lc-rs, TLS 1.2 and 1.3).
    pub fn server_config(&self) -> Result<Arc<ServerConfig>, String> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.cert.clone())], key)
            .map(Arc::new)
            .map_err(|_| "the phone link certificate is not usable".to_string())
    }

    /// The certificate in DER (tests pin it on the client side).
    pub fn cert_der(&self) -> &[u8] {
        &self.cert
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_is_kept_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.fingerprint.len(), 64);
        assert!(first.server_config().is_ok());
        let again = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(again.fingerprint, first.fingerprint);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.path().join(KEY_FILE), b"broken").unwrap();
        let replaced = Identity::load_or_create(dir.path()).unwrap();
        assert_ne!(replaced.fingerprint, first.fingerprint);
    }
}
