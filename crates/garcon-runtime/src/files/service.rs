use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::event_loop::spawn_started;
use garcon_base::keyed_lock::KeyedLock;
use garcon_base::path_boundary::{
    CanonicalProtectedRoots, ProjectPathError, ProtectedRoots, assert_real_within_base,
    resolve_real_within_base,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::executor_path::{to_executor_path, to_native_path};
use garcon_contract::file_contracts::{
    CanonicalFileIdentity, DirectoryEntry, DirectoryNameProblem, FileRevisionResponse,
    FileSaveConflictResolution, FileTreeDirectory, FileTreeEntry, FileTreeEntryType,
    FileTreeHomeDirectory, FileTreeResponse, MAX_FILE_SAVE_BYTES, SaveTextRequest,
    SaveTextResponse, directory_name_problem, is_file_revision, parse_save_text_request,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_interface::{
    domain_error::DomainError,
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileEntry,
        ExecutionFileList, ExecutionFileListRequest, ExecutionFileRead, ExecutionFileSave,
        ExecutionFileTarget, ExecutionFilesService,
    },
};
use garcon_js::{path::native, utf16};
use serde_json::Value;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::cancellation::check_cancelled;

use super::directory_creation::{
    create_child_directory, descriptor_paths_directory, directory_creation_unsupported,
};
use super::directory_reader::{
    file_breadcrumbs, list_project_files, read_directory_candidates, read_file_directory,
    relative_file_path,
};
use super::errors::{directory_creation_error, file_operation_error, file_revision_conflict};
use super::file_revision::{
    VersionedReadOptions, file_too_large, get_file_lock_key, get_file_revision_or_missing,
    read_versioned_file, write_versioned_text_file,
};

pub type AssertAvailable = dyn Fn(Option<&ExecutorCallOptions>) -> ExecutorResult<()>;
pub(crate) type ResolveSaveTarget =
    dyn for<'a> Fn(&'a str, &'a str) -> LocalBoxFuture<'a, Result<String, ProjectPathError>>;
pub(crate) type ReadDirectory =
    dyn for<'a> Fn(
        &'a str,
        &'a str,
        Option<&'a CancellationToken>,
    ) -> LocalBoxFuture<'a, ExecutorResult<Vec<FileTreeEntry>>>;

#[derive(Default)]
pub struct FilesServiceOptions {
    pub coordination: Rc<FileCoordination>,
    pub executor_id: String,
    pub project_base_path: String,
    pub protected_roots: ProtectedRoots,
    pub home_directory: Option<String>,
    pub assert_available: Option<Rc<AssertAvailable>>,
    pub resolve_save_target: Option<Rc<ResolveSaveTarget>>,
    pub read_directory: Option<Rc<ReadDirectory>>,
    pub descriptor_paths: Option<Option<String>>,
    #[cfg(any(test, feature = "test-support"))]
    pub before_write: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>>,
}

const MAX_FILE_CONTENT_OPERATIONS: usize = 8;

#[derive(Default)]
pub struct FileCoordination {
    save_locks: KeyedLock,
    active: Cell<usize>,
}

struct ContentPermit(Rc<FileCoordination>);

impl ContentPermit {
    fn acquire(coordination: &Rc<FileCoordination>) -> Result<Self, DomainError> {
        let active = &coordination.active;
        if active.get() >= MAX_FILE_CONTENT_OPERATIONS {
            return Err(DomainError::new(
                ErrorCode::FILE_SERVICE_BUSY,
                "Too many active file reads or saves",
                503,
                true,
            ));
        }
        active.set(active.get() + 1);
        Ok(Self(coordination.clone()))
    }
}

impl Drop for ContentPermit {
    fn drop(&mut self) {
        self.0.active.set(self.0.active.get() - 1);
    }
}

#[derive(Clone)]
pub struct FilesService {
    options: Rc<FilesServiceOptions>,
    descriptor_paths: Option<String>,
}

impl FilesService {
    pub fn new(options: FilesServiceOptions) -> Self {
        let descriptor_paths = options
            .descriptor_paths
            .clone()
            .unwrap_or_else(|| descriptor_paths_directory().map(str::to_owned));
        Self {
            options: Rc::new(options),
            descriptor_paths,
        }
    }

    pub fn can_create_directories(&self) -> bool {
        self.descriptor_paths.is_some()
    }

    async fn directory(&self, input: Option<&str>) -> ExecutorResult<(String, String)> {
        let root = self.root(&self.options.project_base_path).await?;
        let input = input.filter(|path| !path.is_empty()).unwrap_or(&root);
        let directory = self
            .protected()
            .await?
            .admit(assert_real_within_base(&root, &to_native_path(input, None)).await?)?;
        if !fs::metadata(&directory).await?.is_dir() {
            return Err(DomainError::new(
                ErrorCode::FILE_DIRECTORY_REQUIRED,
                "File tree path must identify a directory",
                400,
                false,
            )
            .into());
        }
        Ok((root, directory))
    }

    async fn root(&self, input: &str) -> ExecutorResult<String> {
        if !is_path_input(input) {
            return Err(DomainError::new_validation("Invalid project path").into());
        }
        let root = assert_real_within_base(
            &to_native_path(&self.options.project_base_path, None),
            &to_native_path(input, None),
        )
        .await?;
        Ok(self.protected().await?.admit(root)?)
    }

    async fn protected(&self) -> ExecutorResult<CanonicalProtectedRoots> {
        Ok(self.options.protected_roots.canonical().await?)
    }

    async fn target(&self, request: &ExecutionFileTarget) -> ExecutorResult<String> {
        validate_target(request)?;
        let root = self.root(&request.project_path).await?;
        let target =
            resolve_real_within_base(&root, &to_native_path(&request.file_path, None)).await?;
        Ok(self.protected().await?.admit(target)?)
    }

    async fn resolve_save_target(&self, root: &str, input: &str) -> ExecutorResult<String> {
        let target = match &self.options.resolve_save_target {
            Some(resolve) => resolve(root, input).await?,
            None => resolve_real_within_base(root, input).await?,
        };
        Ok(self.protected().await?.admit(target)?)
    }

    fn available(&self, options: Option<&ExecutorCallOptions>) -> ExecutorResult<()> {
        check_cancelled(options.and_then(|options| options.signal.as_ref()))?;
        if let Some(check) = &self.options.assert_available {
            check(options)?;
        }
        Ok(())
    }

    async fn run<T>(
        &self,
        options: Option<&ExecutorCallOptions>,
        operation: impl Future<Output = ExecutorResult<T>>,
    ) -> ExecutorResult<T> {
        self.available(options)?;
        operation.await.map_err(file_operation_error)
    }

    async fn run_content<T: 'static, F: Future<Output = ExecutorResult<T>> + 'static>(
        &self,
        options: Option<&ExecutorCallOptions>,
        operation: impl FnOnce(Self) -> F,
    ) -> ExecutorResult<T> {
        self.available(options)?;
        let permit = ContentPermit::acquire(&self.options.coordination)?;
        let operation = operation(self.clone());
        spawn_started(async move {
            let _permit = permit;
            operation.await.map_err(file_operation_error)
        })
        .await?
    }

    pub async fn save_raw(
        &self,
        target: ExecutionFileTarget,
        request: Value,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<SaveTextResponse> {
        self.save_with(target, move || parse_save_text_request(&request), options)
            .await
    }

    async fn save_with(
        &self,
        request_target: ExecutionFileTarget,
        request: impl FnOnce() -> Option<SaveTextRequest> + 'static,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<SaveTextResponse> {
        let later = options.clone();
        self.run_content(options.as_ref(), |this| async move {
            validate_target(&request_target)?;
            let request = request().ok_or_else(|| {
                DomainError::new_validation(
                    "Content, expectedRevision, and conflictResolution are required",
                )
            })?;
            if request.content.len() > MAX_FILE_SAVE_BYTES {
                return Err(file_too_large(MAX_FILE_SAVE_BYTES).into());
            }
            let root = this.root(&request_target.project_path).await?;
            let input = to_native_path(&request_target.file_path, None);
            let target = this.resolve_save_target(&root, &input).await?;
            let key = get_file_lock_key(&target).await?;
            this.options
                .coordination
                .save_locks
                .run_exclusive(
                    &key,
                    || async {
                        this.available(later.as_ref())?;
                        let locked = this.resolve_save_target(&root, &input).await?;
                        if locked != target || get_file_lock_key(&locked).await? != key {
                            return Err(file_revision_conflict().into());
                        }
                        let current = get_file_revision_or_missing(&target).await?;
                        if request.conflict_resolution == FileSaveConflictResolution::Reject
                            && current.as_deref() != Some(request.expected_revision.as_str())
                        {
                            return Err(file_revision_conflict().into());
                        }
                        this.available(later.as_ref())?;
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(before_write) = &this.options.before_write {
                            before_write().await;
                        }
                        let revision = write_versioned_text_file(
                            this.descriptor_paths.as_deref(),
                            &target,
                            &request.content,
                        )
                        .await?;
                        Ok(SaveTextResponse {
                            success: true,
                            path: to_executor_path(&target, None),
                            message: "File saved successfully".to_owned(),
                            revision,
                        })
                    },
                    None,
                )
                .await?
        })
        .await
    }

    async fn tree_home(&self, root: &str) -> Option<FileTreeHomeDirectory> {
        let home = match self.options.home_directory.as_deref() {
            Some(home) => std::borrow::Cow::Borrowed(home),
            None => std::borrow::Cow::Owned(std::env::home_dir()?.to_string_lossy().into_owned()),
        };
        let home = assert_real_within_base(root, &home).await.ok()?;
        fs::metadata(&home)
            .await
            .ok()?
            .is_dir()
            .then(|| FileTreeHomeDirectory {
                path: to_executor_path(&home, None),
                breadcrumbs: file_breadcrumbs(root, &home),
            })
    }
}

fn is_path_input(value: &str) -> bool {
    !value.is_empty() && utf16::len(value) <= 4096 && !value.contains('\0')
}

fn validate_target(target: &ExecutionFileTarget) -> Result<(), DomainError> {
    if !is_path_input(&target.file_path) {
        Err(DomainError::new_validation("Invalid file path"))
    } else {
        Ok(())
    }
}

fn directory_name_message(problem: DirectoryNameProblem) -> &'static str {
    match problem {
        DirectoryNameProblem::Empty => "A directory name is required",
        DirectoryNameProblem::Reserved => "Directory name is reserved",
        DirectoryNameProblem::InvalidCharacter => {
            "Directory name cannot contain path separators or control characters"
        }
        DirectoryNameProblem::TooLong => "Directory name is too long",
    }
}

#[async_trait(?Send)]
impl ExecutionFilesService for FilesService {
    async fn tree(
        &self,
        request: ExecutionDirectoryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileTreeResponse> {
        self.run(options.as_ref(), async {
            let (root, directory) = self.directory(request.directory_path.as_deref()).await?;
            let home_directory = self.tree_home(&root).await;
            let signal = options.as_ref().and_then(|options| options.signal.as_ref());
            let protected = self.protected().await?;
            let mut entries = match &self.options.read_directory {
                Some(read) => read(&root, &directory, signal).await?,
                None => read_file_directory(&root, &directory, &protected, signal).await?,
            };
            entries.retain(|entry| !protected.contains(&to_native_path(&entry.path, None)));
            Ok(FileTreeResponse {
                file_root_path: to_executor_path(&root, None),
                home_directory,
                directory: FileTreeDirectory {
                    path: to_executor_path(&directory, None),
                    relative_path: relative_file_path(&root, &directory),
                    parent_path: (directory != root)
                        .then(|| to_executor_path(&native::dirname(&directory), None)),
                    breadcrumbs: file_breadcrumbs(&root, &directory),
                },
                entries,
            })
        })
        .await
    }

    async fn browse(
        &self,
        request: ExecutionDirectoryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<ExecutionFileEntry>> {
        self.run(options.as_ref(), async {
            let (root, directory) = self.directory(request.directory_path.as_deref()).await?;
            read_directory_candidates(
                &root,
                &directory,
                &self.protected().await?,
                options.as_ref().and_then(|options| options.signal.as_ref()),
            )
            .await
        })
        .await
    }

    async fn list(
        &self,
        request: ExecutionFileListRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileList> {
        self.run(options.as_ref(), async {
            let root = self.root(&request.project_path).await?;
            list_project_files(
                &root,
                &self.protected().await?,
                options.as_ref().and_then(|options| options.signal.as_ref()),
            )
            .await
        })
        .await
    }

    async fn identity(
        &self,
        request: ExecutionFileTarget,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<CanonicalFileIdentity> {
        self.run(options.as_ref(), async {
            validate_target(&request)?;
            let input = to_native_path(&request.file_path, None);
            let normalized = native::normalize(&input);
            if input.is_empty()
                || native::is_absolute(&input)
                || normalized == ".."
                || normalized
                    .strip_prefix("..")
                    .is_some_and(|suffix| suffix.starts_with(native::SEP))
            {
                return Err(
                    DomainError::new_validation("A valid relative file path is required").into(),
                );
            }
            let root = self.root(&request.project_path).await?;
            let target = self
                .protected()
                .await?
                .admit(resolve_real_within_base(&root, &input).await?)?;
            let metadata = fs::metadata(&target).await?;
            let normalized_relative_path = relative_file_path(&root, &target);
            let kind = if metadata.is_file() && !normalized_relative_path.is_empty() {
                FileTreeEntryType::File
            } else if metadata.is_dir() {
                FileTreeEntryType::Directory
            } else {
                return Err(DomainError::new(
                    ErrorCode::FILE_PATH_MUST_IDENTIFY_FILE,
                    "File path must identify a file",
                    400,
                    false,
                )
                .into());
            };
            Ok(CanonicalFileIdentity {
                executor_id: self.options.executor_id.clone(),
                canonical_file_root_path: to_executor_path(&root, None),
                normalized_relative_path,
                r#type: kind,
            })
        })
        .await
    }

    async fn revision(
        &self,
        request: ExecutionFileTarget,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileRevisionResponse> {
        self.run(options.as_ref(), async {
            let target = self.target(&request).await?;
            Ok(match get_file_revision_or_missing(&target).await? {
                Some(revision) => FileRevisionResponse::Ready { revision },
                None => FileRevisionResponse::Missing,
            })
        })
        .await
    }

    async fn read_bounded(
        &self,
        request: garcon_interface::files::ExecutionFileReadRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileRead> {
        self.run_content(options.as_ref(), |this| async move {
            let target = this.target(&request.target).await?;
            let mut bounds = VersionedReadOptions::default();
            if let Some(limit) = request.max_bytes {
                bounds.max_bytes = limit.min(bounds.max_bytes);
            }
            let result =
                read_versioned_file(this.descriptor_paths.as_deref(), &target, bounds).await?;
            Ok(ExecutionFileRead {
                bytes: result.bytes,
                path: to_executor_path(&target, None),
                revision: result.revision,
            })
        })
        .await
    }

    async fn save(
        &self,
        request: ExecutionFileSave,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<SaveTextResponse> {
        self.save_with(
            request.target,
            move || {
                is_file_revision(&Value::String(request.request.expected_revision.clone()))
                    .then_some(request.request)
            },
            options,
        )
        .await
    }

    async fn create_directory(
        &self,
        request: ExecutionDirectoryCreation,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<DirectoryEntry> {
        self.run(options.as_ref(), async {
            let descriptor_paths = self
                .descriptor_paths
                .as_deref()
                .ok_or_else(directory_creation_unsupported)?;
            if let Some(problem) = directory_name_problem(&request.name) {
                return Err(DomainError::new_validation(directory_name_message(problem)).into());
            }
            if !is_path_input(&request.parent_path) {
                return Err(DomainError::new_validation("Invalid directory path").into());
            }
            let (_, directory) = self.directory(Some(&request.parent_path)).await?;
            self.protected()
                .await?
                .admit(native::join(&[&directory, &request.name]))?;
            self.available(options.as_ref())?;
            let target = create_child_directory(descriptor_paths, &directory, &request.name)
                .await
                .map_err(directory_creation_error)?;
            Ok(DirectoryEntry {
                name: request.name,
                path: to_executor_path(&target, None),
                r#type: FileTreeEntryType::Directory,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn save_validation_runs_while_holding_its_content_permit() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let service = FilesService::new(FilesServiceOptions::default());
                let active = Rc::new(Cell::new(None));
                let coordination = service.options.coordination.clone();
                let saving = service.save_with(
                    ExecutionFileTarget {
                        project_path: "project".into(),
                        file_path: "file".into(),
                    },
                    {
                        let active = active.clone();
                        move || {
                            active.set(Some(coordination.active.get()));
                            None
                        }
                    },
                    None,
                );

                assert!(saving.await.is_err());
                assert_eq!(active.get(), Some(1));
                assert_eq!(service.options.coordination.active.get(), 0);
            })
            .await;
    }
}
