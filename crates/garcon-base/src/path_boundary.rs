use std::io;
use std::path::{Path, PathBuf};

use crate::errors::{DiagnosticError, ErrorMetadata, io_error_metadata};
use garcon_js::path::native;
use tokio::fs;

pub const PROJECT_BOUNDARY_ERROR_CODE: &str = "outside_project_base";
pub const PROJECT_BOUNDARY_ERROR_MESSAGE: &str = "Path is outside the allowed base directory";

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ProjectBoundaryError {
    pub message: String,
}

impl Default for ProjectBoundaryError {
    fn default() -> Self {
        Self {
            message: PROJECT_BOUNDARY_ERROR_MESSAGE.into(),
        }
    }
}

impl ProjectBoundaryError {
    pub const ERROR_CODE: &'static str = PROJECT_BOUNDARY_ERROR_CODE;
    pub const STATUS: u16 = 403;
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectPathError {
    #[error(transparent)]
    Boundary(#[from] ProjectBoundaryError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub fn is_project_boundary_error(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<ProjectBoundaryError>()
        || error
            .downcast_ref::<ProjectPathError>()
            .is_some_and(|error| matches!(error, ProjectPathError::Boundary(_)))
}

fn within_resolved_root(root: &str, target: &str) -> bool {
    let relative = native::relative(native::SEP, root, target);
    relative.is_empty()
        || (relative != ".."
            && !relative
                .strip_prefix("..")
                .is_some_and(|tail| tail.starts_with(native::SEP))
            && !native::is_absolute(&relative))
}

fn resolve(target: &str) -> io::Result<String> {
    #[cfg(not(windows))]
    if native::is_absolute(target) {
        return Ok(native::resolve(native::SEP, &[target]));
    }
    let cwd = std::env::current_dir()?;
    Ok(native::resolve(&cwd.to_string_lossy(), &[target]))
}

fn resolve_against(root: &str, path: &str) -> io::Result<String> {
    if native::is_absolute(path) {
        resolve(path)
    } else {
        Ok(native::resolve(root, &[path]))
    }
}

pub async fn realpath(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let canonical = fs::canonicalize(path.as_ref()).await?;
    #[cfg(windows)]
    let canonical = {
        let text = canonical.to_string_lossy();
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{unc}"))
        } else if let Some(disk) = text
            .strip_prefix(r"\\?\")
            .filter(|tail| tail.as_bytes().get(1) == Some(&b':'))
        {
            PathBuf::from(disk)
        } else {
            canonical
        }
    };
    Ok(canonical)
}

pub async fn resolve_real_path(target: &str) -> io::Result<String> {
    resolve_real_path_allow_missing(target).await
}

async fn resolve_real_path_allow_missing(target: &str) -> io::Result<String> {
    let mut candidate = resolve(target)?;
    let mut missing_segments = Vec::new();
    let real_ancestor = loop {
        match realpath(&candidate).await {
            Ok(real) => break real,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::symlink_metadata(&candidate).await {
                    Ok(_) => return Err(error),
                    Err(check) if check.kind() == io::ErrorKind::NotFound => {}
                    Err(check) => return Err(check),
                }
                let parent = native::dirname(&candidate);
                if parent == candidate {
                    return Err(error);
                }
                missing_segments.push(native::basename(&candidate));
                candidate = parent;
            }
            Err(error) => return Err(error),
        }
    };
    let real_ancestor = real_ancestor.to_string_lossy();
    let segments: Vec<_> = missing_segments.iter().rev().map(String::as_str).collect();
    Ok(native::resolve(&real_ancestor, &segments))
}

pub async fn resolve_real_within_base(root: &str, input: &str) -> Result<String, ProjectPathError> {
    let root = resolve(root)?;
    let input = resolve_against(&root, input)?;
    if !within_resolved_root(&root, &input) {
        return Err(ProjectBoundaryError::default().into());
    }
    let real_root = resolve_real_path_allow_missing(&root).await?;
    resolve_real_within_canonical_base(&real_root, &input).await
}

pub async fn resolve_real_within_canonical_base(
    canonical_root: &str,
    input: &str,
) -> Result<String, ProjectPathError> {
    let root = resolve(canonical_root)?;
    let input = resolve_against(&root, input)?;
    let target = resolve_real_path_allow_missing(&input).await?;
    if !within_resolved_root(&root, &target) {
        return Err(ProjectBoundaryError::default().into());
    }
    Ok(target)
}

pub async fn assert_real_within_base(root: &str, target: &str) -> Result<String, ProjectPathError> {
    let root = resolve(root)?;
    let target = resolve_against(&root, target)?;
    if within_resolved_root(&root, &target) {
        return resolve_real_within_base(&root, &target).await;
    }
    let real_root = resolve_real_path_allow_missing(&root).await?;
    let real_target = resolve_real_path_allow_missing(&target).await?;
    if !within_resolved_root(&real_root, &real_target) {
        return Err(ProjectBoundaryError::default().into());
    }
    Ok(real_target)
}

pub const PROTECTED_PATH_MESSAGE: &str = "Path is protected";
pub const CASE_INSENSITIVE_PATHS: bool = cfg!(any(windows, target_os = "macos"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecretFileFamily {
    pub name: &'static str,
}

impl SecretFileFamily {
    pub fn matches(&self, file_name: &str) -> bool {
        self.matches_with(file_name, CASE_INSENSITIVE_PATHS)
    }

    fn matches_with(&self, file_name: &str, case_insensitive: bool) -> bool {
        let name = comparable(self.name, case_insensitive);
        let file_name = comparable(file_name, case_insensitive);
        let quarantined = file_name
            .strip_prefix(&*name)
            .is_some_and(|rest| rest.starts_with(crate::json_file_store::QUARANTINE_INFIX));
        let candidate = file_name
            .strip_prefix('.')
            .and_then(|rest| rest.strip_prefix(&*name))
            .is_some_and(|rest| rest.starts_with('.') && rest.ends_with(".tmp"));
        file_name == name || quarantined || candidate
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProtectedRoots {
    subtrees: std::sync::Arc<[String]>,
    scopes: std::sync::Arc<[String]>,
    families: &'static [SecretFileFamily],
}

impl ProtectedRoots {
    pub fn new(subtrees: impl IntoIterator<Item = String>) -> Self {
        Self {
            subtrees: subtrees.into_iter().collect(),
            ..Self::default()
        }
    }

    pub fn with_secret_files(
        mut self,
        scopes: impl IntoIterator<Item = String>,
        families: &'static [SecretFileFamily],
    ) -> Self {
        self.scopes = scopes.into_iter().collect();
        self.families = families;
        self
    }

    pub async fn canonical(&self) -> io::Result<CanonicalProtectedRoots> {
        let mut subtrees = Vec::with_capacity(self.subtrees.len());
        for root in self.subtrees.iter() {
            subtrees.push(resolve_real_path_allow_missing(root).await?);
        }
        let mut scopes = Vec::with_capacity(self.scopes.len());
        for scope in self.scopes.iter() {
            scopes.push(resolve_real_path_allow_missing(scope).await?);
        }
        Ok(CanonicalProtectedRoots {
            subtrees,
            scopes,
            families: self.families,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct CanonicalProtectedRoots {
    subtrees: Vec<String>,
    scopes: Vec<String>,
    families: &'static [SecretFileFamily],
}

impl CanonicalProtectedRoots {
    pub fn subtrees(&self) -> &[String] {
        &self.subtrees
    }

    pub fn secret_file_scopes(&self) -> &[String] {
        &self.scopes
    }

    pub fn secret_file_families(&self) -> &'static [SecretFileFamily] {
        self.families
    }

    pub fn is_empty(&self) -> bool {
        self.subtrees.is_empty() && (self.scopes.is_empty() || self.families.is_empty())
    }

    pub fn contains(&self, real_path: &str) -> bool {
        if self
            .subtrees
            .iter()
            .any(|root| is_within_real_path(root, real_path))
        {
            return true;
        }
        let name = native::basename(real_path);
        self.families.iter().any(|family| family.matches(&name))
            && self
                .scopes
                .iter()
                .any(|scope| is_within_real_path(scope, real_path))
    }

    pub fn holds_protected_subtree(&self, real_directory: &str) -> bool {
        self.contains(real_directory)
            || self
                .subtrees
                .iter()
                .any(|root| is_within_real_path(real_directory, root))
    }

    pub fn may_hold_secret_files(&self, real_directory: &str) -> bool {
        !self.families.is_empty()
            && self.scopes.iter().any(|scope| {
                is_within_real_path(real_directory, scope)
                    || is_within_real_path(scope, real_directory)
            })
    }

    pub fn admit(&self, real_path: String) -> Result<String, ProjectPathError> {
        if self.contains(&real_path) {
            return Err(ProjectBoundaryError {
                message: PROTECTED_PATH_MESSAGE.into(),
            }
            .into());
        }
        Ok(real_path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretFileSearch {
    Pending,
    Found,
    Absent,
}

pub struct SecretFileScan {
    policy: CanonicalProtectedRoots,
    directories: Vec<PathBuf>,
    open: Option<std::fs::ReadDir>,
}

impl SecretFileScan {
    pub fn new(policy: CanonicalProtectedRoots, real_directory: &str) -> Self {
        Self {
            policy,
            directories: vec![real_directory.into()],
            open: None,
        }
    }

    pub fn advance(&mut self, max_entries: usize) -> io::Result<SecretFileSearch> {
        for _ in 0..max_entries {
            let Some(entries) = &mut self.open else {
                let Some(directory) = self.directories.pop() else {
                    return Ok(SecretFileSearch::Absent);
                };
                self.open = existing(std::fs::read_dir(directory))?;
                continue;
            };
            let Some(entry) = entries.next() else {
                self.open = None;
                continue;
            };
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if self
                .policy
                .families
                .iter()
                .any(|family| family.matches(&name))
                && self.policy.contains(&entry.path().to_string_lossy())
            {
                return Ok(SecretFileSearch::Found);
            }
            if existing(entry.file_type())?.is_some_and(|kind| kind.is_dir()) {
                self.directories.push(entry.path());
            }
        }
        Ok(SecretFileSearch::Pending)
    }
}

fn existing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn is_within_real_path(root: &str, path: &str) -> bool {
    within_resolved_root(
        &comparable(root, CASE_INSENSITIVE_PATHS),
        &comparable(path, CASE_INSENSITIVE_PATHS),
    )
}

fn comparable(path: &str, case_insensitive: bool) -> std::borrow::Cow<'_, str> {
    if case_insensitive {
        std::borrow::Cow::Owned(path.to_lowercase())
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

#[cfg(all(test, windows))]
pub(crate) mod windows_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn accepts_an_in_base_directory_whose_name_begins_with_two_dots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_str().unwrap();
        let project = temp.path().join("..cache");
        fs::create_dir(&project).await.unwrap();
        assert_eq!(
            resolve_real_within_base(root, "..cache").await.unwrap(),
            project.canonicalize().unwrap().to_str().unwrap(),
        );
    }

    #[tokio::test]
    async fn rejects_a_symlink_leading_outside_and_does_not_treat_a_dangling_symlink_as_missing() {
        let temp = tempfile::tempdir().unwrap();
        let allowed = temp.path().join("allowed");
        fs::create_dir(&allowed).await.unwrap();
        std::os::unix::fs::symlink(temp.path(), allowed.join("outside")).unwrap();
        std::os::unix::fs::symlink(allowed.join("nowhere"), allowed.join("dangling")).unwrap();
        let root = allowed.to_str().unwrap();
        let error = resolve_real_within_base(root, "outside/not-created")
            .await
            .unwrap_err();
        assert!(is_project_boundary_error(&error));
        let error = resolve_real_within_base(root, "dangling/not-created")
            .await
            .unwrap_err();
        assert!(
            matches!(error, ProjectPathError::Io(error) if error.kind() == io::ErrorKind::NotFound)
        );
    }

    #[tokio::test]
    async fn accepts_canonical_targets_through_an_alias_only_when_asserting() {
        let temp = tempfile::tempdir().unwrap();
        let allowed = temp.path().join("allowed");
        let alias = temp.path().join("alias");
        fs::create_dir(&allowed).await.unwrap();
        std::os::unix::fs::symlink(&allowed, &alias).unwrap();
        let target = allowed.canonicalize().unwrap().join("not-created");
        let target = target.to_str().unwrap();
        let alias = alias.to_str().unwrap();
        assert_eq!(
            assert_real_within_base(alias, target).await.unwrap(),
            target
        );
        let error = resolve_real_within_base(alias, target).await.unwrap_err();
        assert!(is_project_boundary_error(&error));
    }

    #[tokio::test]
    async fn resolves_a_name_containing_a_backslash_like_any_other_name() {
        let temp = tempfile::tempdir().unwrap();
        let canonical = temp.path().canonicalize().unwrap();
        let root = canonical.to_str().unwrap();
        let literal = canonical.join(r"back\slash");
        let alias = canonical.join("alias");
        fs::create_dir(&literal).await.unwrap();
        std::os::unix::fs::symlink(&literal, &alias).unwrap();
        assert_eq!(
            resolve_real_within_base(root, r"back\slash").await.unwrap(),
            literal.to_str().unwrap()
        );
        assert_eq!(
            resolve_real_within_base(root, "alias").await.unwrap(),
            literal.to_str().unwrap()
        );
        assert_eq!(
            resolve_real_within_base(root, r"missing\file")
                .await
                .unwrap(),
            format!(r"{root}/missing\file")
        );
    }

    #[test]
    fn secret_file_families_follow_the_case_rule_of_the_file_system() {
        let family = SecretFileFamily {
            name: "executor-secret.json",
        };
        for name in [
            "executor-secret.json",
            "executor-secret.json.corrupt-20260101T000000000Z-abcdef12",
            ".executor-secret.json.synthetic.tmp",
        ] {
            let mixed = name.replace("executor-secret", "Executor-Secret");
            for insensitive in [false, true] {
                assert!(family.matches_with(name, insensitive), "{name}");
                assert_eq!(family.matches_with(&mixed, insensitive), insensitive);
                assert_eq!(
                    family.matches_with(&name.to_uppercase(), insensitive),
                    insensitive
                );
            }
            assert_eq!(family.matches(&mixed), CASE_INSENSITIVE_PATHS);
        }
        for other in ["Executor-Secret.json.bak", "my-executor-secret.json"] {
            assert!(!family.matches_with(other, true), "{other}");
        }
    }

    #[tokio::test]
    async fn protected_roots_cover_their_canonical_subtree_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let root = root.to_str().unwrap();
        std::fs::create_dir_all(format!("{root}/real/credentials")).unwrap();
        std::os::unix::fs::symlink(format!("{root}/real"), format!("{root}/link")).unwrap();
        let protected = ProtectedRoots::new([
            format!("{root}/link/credentials"),
            format!("{root}/missing/credentials"),
        ])
        .canonical()
        .await
        .unwrap();
        for inside in [
            format!("{root}/real/credentials"),
            format!("{root}/real/credentials/v1/x.json"),
            format!("{root}/missing/credentials/later"),
        ] {
            assert!(protected.contains(&inside), "{inside}");
            assert!(protected.admit(inside).is_err());
        }
        for outside in [
            format!("{root}/real"),
            format!("{root}/real/credentials-other"),
            format!("{root}/link/credentials"),
        ] {
            assert!(!protected.contains(&outside), "{outside}");
        }
        assert!(
            ProtectedRoots::default()
                .canonical()
                .await
                .unwrap()
                .admit(root.into())
                .is_ok()
        );
    }
}

impl DiagnosticError for ProjectBoundaryError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("ProjectBoundaryError")
    }
}

impl DiagnosticError for ProjectPathError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        match self {
            Self::Io(error) => io_error_metadata(error),
            Self::Boundary(error) => error.diagnostic_metadata(),
        }
    }
}
