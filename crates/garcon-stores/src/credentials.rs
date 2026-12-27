use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io,
    path::Path,
    rc::Rc,
};

use crate::error::{StoreError, StoreResult};
use garcon_base::{
    json_file_store::{JsonFileStore, ReplacementCheck, StagedFile, StoredContents},
    private_file::{
        CREDENTIALS_DIRECTORY,
        secure_directory::{PrivateFileName, SecureDirectory},
    },
    sensitive::{SensitiveBytes, SensitiveString},
};

mod files;
mod identity;

const OWNER_INITIALIZATION_ATTEMPTS: usize = 3;

pub enum OwnerFile<T> {
    Loaded(T, StoredContents),
    Initialized,
}

pub struct CommittedOwner<'a> {
    settings: &'a Path,
    contents: StoredContents,
}

impl<'a> CommittedOwner<'a> {
    pub fn new(settings: &'a Path, committed: &impl serde::Serialize) -> serde_json::Result<Self> {
        Ok(Self {
            settings,
            contents: StoredContents::of_private_json(committed)?,
        })
    }

    pub fn loaded(settings: &'a Path, contents: StoredContents) -> Self {
        Self { settings, contents }
    }

    pub fn into_contents(self) -> StoredContents {
        self.contents
    }

    pub async fn assert_current(&self) -> io::Result<()> {
        if self.contents.matches(self.settings).await {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "{} changed outside Garcon. Restart to reload it.",
            self.settings.display()
        )))
    }
}

pub use files::{MAX_CREDENTIAL_VALUE_BYTES, MAX_SLOT_IDENTIFIER_BYTES};
pub use identity::{
    CredentialGeneration, CredentialNamespace, CredentialReference, CredentialSlot,
};

const CREATE_ATTEMPTS: usize = 4;
const SCAN_BATCH: usize = 1_024;
const REMOVAL_BATCH: usize = 64;

type GenerateCredential = Rc<dyn Fn() -> io::Result<CredentialGeneration>>;

pub enum CredentialEdit {
    Keep,
    Replace(SensitiveString),
    Clear,
}

pub struct CredentialStore {
    namespace: CredentialNamespace,
    directory: SecureDirectory,
    retained: Rc<RefCell<HashMap<CredentialGeneration, usize>>>,
    generate: GenerateCredential,
}

#[must_use = "dropping the lease allows cleanup of the retained generations"]
pub struct CredentialLease {
    retained: Rc<RefCell<HashMap<CredentialGeneration, usize>>>,
    generations: Vec<CredentialGeneration>,
}

impl Drop for CredentialLease {
    fn drop(&mut self) {
        let mut retained = self.retained.borrow_mut();
        for generation in &self.generations {
            if let Some(count) = retained.get_mut(generation) {
                *count -= 1;
                if *count == 0 {
                    retained.remove(generation);
                }
            }
        }
    }
}

pub struct CredentialCandidate {
    reference: CredentialReference,
    staged: StagedFile,
    _lease: CredentialLease,
}

impl CredentialCandidate {
    pub fn reference(&self) -> &CredentialReference {
        &self.reference
    }
}

impl CredentialStore {
    pub async fn open(config_dir: &Path, namespace: CredentialNamespace) -> io::Result<Rc<Self>> {
        Self::open_with(config_dir, namespace, Rc::new(CredentialGeneration::random)).await
    }

    pub(crate) async fn open_with(
        config_dir: &Path,
        namespace: CredentialNamespace,
        generate: GenerateCredential,
    ) -> io::Result<Rc<Self>> {
        let segments = [CREDENTIALS_DIRECTORY, "v1", namespace.directory()]
            .map(|segment| {
                PrivateFileName::new(segment)
                    .ok_or_else(|| io::Error::other("Invalid credential directory"))
            })
            .into_iter()
            .collect::<io::Result<Vec<_>>>()?;
        let directory = SecureDirectory::open(config_dir, &segments).await?;
        Ok(Rc::new(Self {
            namespace,
            directory,
            retained: Rc::default(),
            generate,
        }))
    }

    pub fn retain<'a>(
        &self,
        references: impl IntoIterator<Item = &'a CredentialReference>,
    ) -> CredentialLease {
        let generations: Vec<_> = references
            .into_iter()
            .map(CredentialReference::generation)
            .collect();
        let mut retained = self.retained.borrow_mut();
        for generation in &generations {
            *retained.entry(*generation).or_default() += 1;
        }
        CredentialLease {
            retained: self.retained.clone(),
            generations,
        }
    }

    pub async fn create(
        &self,
        slot: &CredentialSlot,
        value: &SensitiveString,
    ) -> io::Result<CredentialCandidate> {
        self.assert_namespace(slot)?;
        let envelope = files::encode(slot, value)?;
        for _ in 0..CREATE_ATTEMPTS {
            let reference = CredentialReference::new((self.generate)()?);
            let lease = self.retain([&reference]);
            let name = reference.generation().file_name()?;
            let contents = || SensitiveBytes::new(envelope.expose().to_vec());
            match self.directory.create_new(&name, contents()).await {
                Ok(()) => {
                    return Ok(CredentialCandidate {
                        reference,
                        staged: StagedFile::new(name, contents()),
                        _lease: lease,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Credential generation collided repeatedly",
        ))
    }

    pub fn check_replacement<'a>(
        &'a self,
        owner: &'a CommittedOwner<'_>,
        candidates: impl IntoIterator<Item = &'a CredentialCandidate>,
    ) -> ReplacementCheck<'a> {
        let staged = candidates
            .into_iter()
            .map(|candidate| &candidate.staged)
            .collect();
        ReplacementCheck::new(&owner.contents, &self.directory, staged)
    }

    pub async fn assert_in_place(&self) -> io::Result<()> {
        self.directory.assert_in_place().await
    }

    pub async fn read(
        &self,
        slot: &CredentialSlot,
        reference: &CredentialReference,
    ) -> io::Result<SensitiveString> {
        self.assert_namespace(slot)?;
        let _lease = self.retain([reference]);
        let name = reference.generation().file_name()?;
        let bytes = self
            .directory
            .read(&name, files::MAX_ENVELOPE_BYTES)
            .await
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => {
                    io::Error::new(io::ErrorKind::NotFound, "Stored credential is missing")
                }
                _ => error,
            })?;
        files::decode(slot, &bytes)
    }

    pub async fn discard_if_current(
        &self,
        owner: &CommittedOwner<'_>,
        references: impl IntoIterator<Item = CredentialReference>,
    ) -> io::Result<usize> {
        let generations = references
            .into_iter()
            .map(|reference| reference.generation())
            .collect();
        self.remove_unretained(generations, async || owner.assert_current().await)
            .await
    }

    pub async fn load_owner<T>(
        &self,
        settings: &Path,
        initial: &impl serde::Serialize,
        read: impl AsyncFn() -> StoreResult<Option<(T, StoredContents)>>,
    ) -> StoreResult<OwnerFile<T>> {
        for _ in 0..OWNER_INITIALIZATION_ATTEMPTS {
            assert_regular_owner_file(settings).await?;
            if let Some((loaded, contents)) = read().await? {
                return Ok(OwnerFile::Loaded(loaded, contents));
            }
            if JsonFileStore::default()
                .create_private_json(settings, initial, async || {
                    self.assert_unowned_namespace_empty(settings).await
                })
                .await?
            {
                return Ok(OwnerFile::Initialized);
            }
        }
        Err(StoreError::from(format!(
            "{} kept changing during startup. Restart once it is stable.",
            settings.display()
        )))
    }

    async fn assert_unowned_namespace_empty(&self, settings: &Path) -> io::Result<()> {
        let mut scan = Some(self.directory.scan().await?);
        while let Some(entries) = scan {
            let batch = entries.next_batch(SCAN_BATCH).await?;
            if !generations(&batch.names).is_empty() {
                return Err(io::Error::other(format!(
                    "Stored credentials exist but {} is missing. Restore it before starting.",
                    settings.display()
                )));
            }
            scan = batch.rest;
        }
        self.assert_in_place().await
    }

    pub async fn sweep(
        &self,
        owner: &CommittedOwner<'_>,
        reachable: &HashSet<CredentialGeneration>,
    ) -> io::Result<usize> {
        self.sweep_in_batches(owner, reachable, SCAN_BATCH).await
    }

    async fn sweep_in_batches(
        &self,
        owner: &CommittedOwner<'_>,
        reachable: &HashSet<CredentialGeneration>,
        entry_limit: usize,
    ) -> io::Result<usize> {
        let mut removed = 0;
        let mut failure = None;
        let mut scan = Some(self.directory.scan().await?);
        while let Some(entries) = scan {
            let batch = entries.next_batch(entry_limit).await?;
            let mut orphans = generations(&batch.names);
            orphans.retain(|generation| !reachable.contains(generation));
            let removal = self
                .remove_unretained(orphans, async || owner.assert_current().await)
                .await;
            match removal {
                Ok(count) => removed += count,
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
            scan = batch.rest;
        }
        failure.map_or(Ok(removed), Err)
    }

    async fn remove_unretained(
        &self,
        generations: Vec<CredentialGeneration>,
        admit_removal: impl AsyncFn() -> io::Result<()>,
    ) -> io::Result<usize> {
        let mut removed = 0;
        let mut failure = None;
        for batch in generations.chunks(REMOVAL_BATCH) {
            let names = {
                let retained = self.retained.borrow();
                batch
                    .iter()
                    .filter(|generation| !retained.contains_key(generation))
                    .map(|generation| generation.file_name())
                    .collect::<io::Result<Vec<_>>>()?
            };
            if !names.is_empty() {
                admit_removal().await?;
                match self.directory.remove(names).await {
                    Ok(count) => removed += count,
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            tokio::task::yield_now().await;
        }
        failure.map_or(Ok(removed), Err)
    }

    fn assert_namespace(&self, slot: &CredentialSlot) -> io::Result<()> {
        if slot.namespace() != self.namespace {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Credential slot belongs to another namespace",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

fn generations(names: &[PrivateFileName]) -> Vec<CredentialGeneration> {
    names
        .iter()
        .filter_map(CredentialGeneration::from_file_name)
        .collect()
}

pub async fn assert_regular_owner_file(settings: &Path) -> io::Result<()> {
    match tokio::fs::symlink_metadata(settings).await {
        Ok(metadata) if metadata.file_type().is_symlink() || is_reparse_point(&metadata) => {
            Err(io::Error::other(format!(
                "{} is a link. Replace it with the regular settings file before starting.",
                settings.display()
            )))
        }
        Ok(metadata) if !metadata.is_file() => Err(io::Error::other(format!(
            "{} is not a regular file. Replace it with the regular settings file before starting.",
            settings.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_: &std::fs::Metadata) -> bool {
    false
}
