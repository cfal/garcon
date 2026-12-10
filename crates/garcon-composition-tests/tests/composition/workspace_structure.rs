//! Architecture tests over the workspace's manifests and sources, one module
//! per subject, and the helpers they share.

mod lifecycle;
mod manifests;
mod panic_sites;
mod path_modules;
mod providers;
mod roles;
mod test_seams;
mod transcript;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn crates_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate lives in the crates directory")
}

fn workspace_root() -> &'static Path {
    crates_root()
        .parent()
        .expect("the crates directory lives in the workspace")
}

fn rust_sources(path: &Path) -> Vec<PathBuf> {
    fn collect(path: &Path, files: &mut Vec<PathBuf>) {
        for entry in path.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != "tests" {
                    collect(&path, files);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && path.file_stem().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name != "tests" && !name.ends_with("_tests")
                })
            {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(path, &mut files);
    assert!(
        !files.is_empty(),
        "no Rust sources under {}",
        path.display()
    );
    files
}

fn source_at(path: &str) -> String {
    std::fs::read_to_string(crates_root().join(path)).unwrap()
}

fn provider_source_roots() -> Vec<PathBuf> {
    crates_root()
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("garcon-agent-")
        })
        .map(|path| path.join("src"))
        .collect()
}

#[expect(
    clippy::disallowed_methods,
    reason = "cargo metadata is not outside JSON, and the binary crate has no JSON dependency of its own"
)]
fn metadata() -> Value {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--manifest-path",
        ])
        .arg(workspace_root().join("Cargo.toml"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata prints JSON")
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// Whether a `cfg` attribute compiles its item only for tests: `test`,
/// `feature = "test-support"`, an `all` with one of them, or an `any` of them.
fn compiled_only_for_tests(attr: &syn::Attribute) -> bool {
    fn test_only(meta: &syn::Meta) -> bool {
        let nested = |list: &syn::MetaList| {
            list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .map(|metas| metas.into_iter().collect::<Vec<_>>())
            .unwrap_or_default()
        };
        match meta {
            syn::Meta::Path(path) => path.is_ident("test"),
            syn::Meta::NameValue(pair) => {
                pair.path.is_ident("feature")
                    && matches!(
                        &pair.value,
                        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(name), .. })
                            if name.value() == "test-support"
                    )
            }
            syn::Meta::List(list) if list.path.is_ident("all") => {
                nested(list).iter().any(test_only)
            }
            syn::Meta::List(list) if list.path.is_ident("any") => {
                let metas = nested(list);
                !metas.is_empty() && metas.iter().all(test_only)
            }
            syn::Meta::List(_) => false,
        }
    }
    attr.path().is_ident("cfg")
        && attr
            .parse_args::<syn::Meta>()
            .is_ok_and(|meta| test_only(&meta))
}

/// The Rust sources of every crate, by crate directory.
fn crate_sources() -> Vec<(String, PathBuf)> {
    let mut sources = Vec::new();
    for entry in crates_root().read_dir().unwrap() {
        let crate_root = entry.unwrap().path();
        let source_root = crate_root.join("src");
        if !source_root.is_dir() {
            continue;
        }
        let krate = crate_root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        sources.extend(
            rust_sources(&source_root)
                .into_iter()
                .map(|path| (krate.clone(), path)),
        );
    }
    assert!(
        sources.iter().any(|(krate, _)| krate == "garcon-base"),
        "found no crate sources at the workspace root"
    );
    sources
}

/// The Rust files under a crate, skipping a build directory left inside it.
fn all_rust_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in directory.read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_none_or(|name| name != "target") {
                files.extend(all_rust_files(&path));
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}
