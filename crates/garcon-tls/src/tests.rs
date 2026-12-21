use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use rustls::RootCertStore;

use super::{default_roots, is_hashed_certificate};

const UNPARSABLE_DER: &str = "-----BEGIN CERTIFICATE-----\nAAECAwQ=\n-----END CERTIFICATE-----\n";
const INVALID_BASE64: &str = "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n";
const UNTERMINATED: &str = "-----BEGIN CERTIFICATE-----\nAAECAwQ=\n";

fn certificate() -> String {
    rcgen::generate_simple_self_signed(vec!["roots.test".to_owned()])
        .expect("a test certificate")
        .cert
        .pem()
}

struct Loaded {
    added: usize,
    warnings: Vec<String>,
}

fn load(vars: &[(&str, &Path)]) -> Loaded {
    let missing = Path::new("/nonexistent/garcon-tls-test");
    let lookup = |name: &str| -> Option<OsString> {
        let value = vars
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value);
        match name {
            "SSL_CERT_FILE" | "SSL_CERT_DIR" => Some(value.unwrap_or(missing).into()),
            _ => value.map(Into::into),
        }
    };
    let mut warnings = Vec::new();
    let roots: RootCertStore = default_roots(lookup, |message| warnings.push(message.to_owned()));
    Loaded {
        added: roots.len() - webpki_roots::TLS_SERVER_ROOTS.len(),
        warnings,
    }
}

fn write(directory: &Path, name: &str, contents: &str) -> PathBuf {
    let path = directory.join(name);
    fs::write(&path, contents).expect("a written test file");
    path
}

#[test]
fn keeps_the_parsable_roots_of_a_mixed_bundle_and_reports_the_rest() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let bundle = [
        certificate(),
        UNPARSABLE_DER.to_owned(),
        certificate(),
        INVALID_BASE64.to_owned(),
    ]
    .concat();
    let file = write(directory.path(), "bundle.pem", &bundle);

    let loaded = load(&[("SSL_CERT_FILE", &file)]);

    assert_eq!(loaded.added, 2);
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    assert!(
        loaded.warnings[0].starts_with(&format!(
            "Skipped 2 of 4 CA certificates from {}: base64 decode error",
            file.display()
        )),
        "{:?}",
        loaded.warnings
    );
}

#[test]
fn reports_an_empty_bundle() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let file = write(directory.path(), "empty.pem", "");

    let loaded = load(&[("SSL_CERT_FILE", &file)]);

    assert_eq!(loaded.added, 0);
    assert_eq!(
        loaded.warnings,
        [format!(
            "Ignoring CA certificates from {}: no certificates found",
            file.display()
        )]
    );
}

#[test]
fn reports_a_malformed_bundle() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let file = write(
        directory.path(),
        "malformed.pem",
        &[UNPARSABLE_DER, UNTERMINATED].concat(),
    );

    let loaded = load(&[("NODE_EXTRA_CA_CERTS", &file)]);

    assert_eq!(loaded.added, 0);
    assert_eq!(
        loaded.warnings,
        [format!(
            "Skipped 2 of 2 CA certificates from {}: missing PEM section end marker",
            file.display()
        )]
    );
}

#[test]
fn loads_only_hashed_files_from_every_certificate_directory() {
    let first = tempfile::tempdir().expect("a temporary directory");
    let second = tempfile::tempdir().expect("a temporary directory");
    write(first.path(), "5ed36f99.0", &certificate());
    write(first.path(), "5ED36F99.12", &certificate());
    write(first.path(), "5ed36f99.r0", &certificate());
    write(first.path(), "5ed36f9.0", &certificate());
    write(first.path(), "ca-certificates.crt", &certificate());
    fs::create_dir(first.path().join("0123abcd.1")).expect("a directory");
    write(second.path(), "0123abcd.0", &certificate());
    let directories =
        std::env::join_paths([first.path(), second.path()]).expect("joinable directories");

    let loaded = load(&[("SSL_CERT_DIR", Path::new(&directories))]);

    assert_eq!(loaded.added, 3);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
}

#[test]
fn reports_hashed_files_that_hold_no_usable_certificate() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    write(directory.path(), "5ed36f99.0", &certificate());
    let broken = write(directory.path(), "5ed36f99.1", UNPARSABLE_DER);

    let loaded = load(&[("SSL_CERT_DIR", directory.path())]);

    assert_eq!(loaded.added, 1);
    assert_eq!(
        loaded.warnings,
        [format!(
            "Skipped 1 of 1 CA certificates from {}: not a valid X.509 certificate",
            broken.display()
        )]
    );
}

#[test]
fn passes_over_missing_default_sources_but_reports_missing_extra_certificates() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let extra = directory.path().join("extra.pem");

    let loaded = load(&[("NODE_EXTRA_CA_CERTS", &extra)]);

    assert_eq!(loaded.added, 0);
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    assert!(
        loaded.warnings[0].starts_with(&format!(
            "Ignoring CA certificates from {}: ",
            extra.display()
        )),
        "{:?}",
        loaded.warnings
    );
}

#[test]
fn reports_an_unreadable_certificate_file() {
    let directory = tempfile::tempdir().expect("a temporary directory");

    let loaded = load(&[("SSL_CERT_FILE", directory.path())]);

    assert_eq!(loaded.added, 0);
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    assert!(
        loaded.warnings[0].starts_with(&format!(
            "Ignoring CA certificates from {}: ",
            directory.path().display()
        )),
        "{:?}",
        loaded.warnings
    );
}

#[test]
fn recognizes_openssl_hashed_certificate_names() {
    for name in ["5ed36f99.0", "5ED36F99.0", "0123abcd.12"] {
        assert!(is_hashed_certificate(name), "{name}");
    }
    for name in [
        "5ed36f99.r0",
        "5ed36f99.",
        "5ed36f9.0",
        "5ed36f99a.0",
        "5ed36g99.0",
        "5ed36f99.0.pem",
        "ca-certificates.crt",
    ] {
        assert!(!is_hashed_certificate(name), "{name}");
    }
}
