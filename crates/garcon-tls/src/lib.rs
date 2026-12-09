//! Bun-compatible default client trust shared by HTTPS and WSS.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use rustls::crypto::ring::default_provider;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, ConfigBuilder, Error, RootCertStore, WantsVerifier};
use rustls_pki_types::pem::{self, PemObject};

pub fn client_config_builder() -> Result<ConfigBuilder<ClientConfig, WantsVerifier>, Error> {
    ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
}

/// Builds a client configuration that trusts the default roots. The first call
/// loads them from the process environment and caches them, so only its `warn`
/// receives the certificate sources that were skipped.
pub fn verified_client_config(warn: impl FnMut(&str)) -> Result<ClientConfig, Error> {
    static DEFAULT: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    let builder = client_config_builder()?;
    let roots = DEFAULT
        .get_or_init(|| Arc::new(default_roots(|name| env::var_os(name), warn)))
        .clone();
    Ok(builder.with_root_certificates(roots).with_no_client_auth())
}

fn default_roots(
    env: impl Fn(&str) -> Option<OsString>,
    mut warn: impl FnMut(&str),
) -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    // Bun adds OpenSSL's default paths even without NODE_USE_SYSTEM_CA, and
    // OpenSSL passes over a default path that does not exist.
    let file = env("SSL_CERT_FILE").unwrap_or_else(|| "/etc/ssl/cert.pem".into());
    add_default_pem_file(&mut roots, Path::new(&file), &mut warn);
    let directories = env("SSL_CERT_DIR").unwrap_or_else(|| "/etc/ssl/certs".into());
    for directory in env::split_paths(&directories) {
        match fs::read_dir(&directory) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    if is_hashed_certificate(&entry.file_name().to_string_lossy())
                        && entry.path().is_file()
                    {
                        add_default_pem_file(&mut roots, &entry.path(), &mut warn);
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => warn(&format!(
                "Ignoring CA certificates in {}: {error}",
                directory.display()
            )),
        }
    }

    if let Some(extra) = env("NODE_EXTRA_CA_CERTS").filter(|path| !path.is_empty()) {
        let extra = PathBuf::from(extra);
        let loaded = add_pem_file(&mut roots, &extra);
        report_skipped(&extra, loaded, &mut warn);
    }
    roots
}

fn is_hashed_certificate(name: &str) -> bool {
    name.split_once('.').is_some_and(|(hash, index)| {
        hash.len() == 8
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !index.is_empty()
            && index.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The certificates one PEM file added, and why each of the others was skipped.
struct PemFile {
    added: usize,
    skipped: Vec<String>,
}

fn add_default_pem_file(roots: &mut RootCertStore, path: &Path, warn: &mut impl FnMut(&str)) {
    match add_pem_file(roots, path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        loaded => report_skipped(path, loaded, warn),
    }
}

fn add_pem_file(roots: &mut RootCertStore, path: &Path) -> io::Result<PemFile> {
    let contents = fs::read(path)?;
    let mut certificates = Vec::new();
    let mut skipped = Vec::new();
    for section in CertificateDer::pem_slice_iter(&contents) {
        match section {
            Ok(certificate) => certificates.push(certificate),
            Err(error) => skipped.push(describe_pem_error(&error)),
        }
    }
    let (added, ignored) = roots.add_parsable_certificates(certificates);
    skipped.extend((0..ignored).map(|_| "not a valid X.509 certificate".to_owned()));
    Ok(PemFile { added, skipped })
}

fn describe_pem_error(error: &pem::Error) -> String {
    // The marker variants carry raw bytes, which their `Display` prints as a list.
    match error {
        pem::Error::MissingSectionEnd { .. } => "missing PEM section end marker".to_owned(),
        pem::Error::IllegalSectionStart { .. } => "malformed PEM section start".to_owned(),
        error => error.to_string(),
    }
}

fn report_skipped(path: &Path, loaded: io::Result<PemFile>, warn: &mut impl FnMut(&str)) {
    let path = path.display();
    match loaded {
        Err(error) => warn(&format!("Ignoring CA certificates from {path}: {error}")),
        Ok(PemFile { added: 0, skipped }) if skipped.is_empty() => warn(&format!(
            "Ignoring CA certificates from {path}: no certificates found"
        )),
        Ok(PemFile { added, skipped }) => {
            if let Some(reason) = skipped.first() {
                warn(&format!(
                    "Skipped {} of {} CA certificates from {path}: {reason}",
                    skipped.len(),
                    added + skipped.len()
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests;
