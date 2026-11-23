//! TLS on the fleet port. Members pin the relay's identity key, not the certificate, so it can be
//! self-signed, or one the host provides, and can renew freely. The identity handshake is bound
//! to this TLS session (see [`crate::binding`]), so the relay must end TLS itself.

use std::io;
use std::path::Path;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use crate::config::Config;
use crate::store::{create_private, private_dir};

pub const TLS_DIR: &str = "tls";

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Makes a self-signed certificate for `hostname` in `dir` unless one is there.
fn ensure_self_signed(dir: &Path, hostname: &str) -> io::Result<()> {
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    if cert.exists() && key.exists() {
        return Ok(());
    }
    private_dir(dir)?;
    let made = rcgen::generate_simple_self_signed(vec![hostname.to_owned()]).map_err(other)?;
    let _ = std::fs::remove_file(&key);
    let _ = std::fs::remove_file(&cert);
    io::Write::write_all(
        &mut create_private(&key)?,
        made.signing_key.serialize_pem().as_bytes(),
    )?;
    io::Write::write_all(&mut create_private(&cert)?, made.cert.pem().as_bytes())?;
    tracing::info!("made a self-signed certificate for {hostname}");
    Ok(())
}

pub fn server_config(config: &Config) -> io::Result<Arc<ServerConfig>> {
    let (cert_path, key_path) = match &config.tls {
        Some(files) => (files.cert.clone(), files.key.clone()),
        None => {
            let dir = config.data_dir.join(TLS_DIR);
            ensure_self_signed(&dir, &config.hostname)?;
            (dir.join("cert.pem"), dir.join("key.pem"))
        }
    };
    let certs = CertificateDer::pem_file_iter(&cert_path)
        .and_then(|i| i.collect::<Result<Vec<_>, _>>())
        .map_err(|e| other(format!("{}: {e}", cert_path.display())))?;
    if certs.is_empty() {
        return Err(other(format!("{}: no certificate", cert_path.display())));
    }
    let key = PrivateKeyDer::from_pem_file(&key_path)
        .map_err(|e| other(format!("{}: {e}", key_path.display())))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(other)?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(other)?;
    Ok(Arc::new(tls))
}
