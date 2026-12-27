use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use garcon_base::json_file_store::QUARANTINE_INFIX;
use garcon_base::path_boundary::{
    CASE_INSENSITIVE_PATHS, CanonicalProtectedRoots, ProtectedRoots, SecretFileScan,
    SecretFileSearch, is_within_real_path, realpath, resolve_real_path, resolve_real_within_base,
};
use garcon_contract::git_error::{GitServiceError, GitServiceErrorCode};
use garcon_contract::git_execution::GIT_OPERATION_TIMEOUT_MS;
use garcon_interface::{
    abort_signal::AbortSignal,
    diagnostics::{is_abort_error, is_timeout_error},
    resources::ExecutorResult,
};
use garcon_js::path::native;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::ChildEnvironment;
use crate::cancellation::check_cancelled;
use crate::gh::gh_types::GhProcessError;

use super::git_domain_error::GitDomainError;
use super::types::{GitCommandOptions, GitProcessError};

const MIN_OPERATION_TIMEOUT: Duration = Duration::from_millis(1);
const SECRET_SCAN_STEP_ENTRIES: usize = 4096;
const MAX_OPERATION_TIMEOUT: Duration = Duration::from_secs(1_000_000_000);

struct GitOperation {
    signal: CancellationToken,
    caller: Option<AbortSignal>,
    deadline_fired: Cell<bool>,
    deadline: Instant,
    root: RefCell<String>,
    child_environment: Option<ChildEnvironment>,
    pending: Cell<usize>,
    settled: Notify,
    closed: Cell<bool>,
    output_truncated: Cell<bool>,
    mutation_dispatched: Cell<bool>,
    protected: RefCell<CanonicalProtectedRoots>,
}

impl GitOperation {
    fn check_cancelled(&self) -> ExecutorResult<()> {
        if self.signal.is_cancelled()
            && !self.deadline_fired.get()
            && let Some(reason) = self.caller.as_ref().and_then(AbortSignal::reason)
        {
            return Err(reason.into());
        }
        check_git_cancelled(&self.signal)
    }
}

tokio::task_local! {
    static CURRENT: Rc<GitOperation>;
}

fn current() -> Option<Rc<GitOperation>> {
    CURRENT.try_with(Rc::clone).ok()
}

fn scoped_option(
    current: &GitOperation,
    options: &mut GitCommandOptions,
) -> Result<(), GitServiceError> {
    if current.closed.get() || current.signal.is_cancelled() {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_TIMEOUT,
            "Git operation expired or was cancelled",
        ));
    }
    let budget = current
        .deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
        * 1000.0;
    options.timeout_ms = Some(
        options
            .timeout_ms
            .unwrap_or(GIT_OPERATION_TIMEOUT_MS as f64)
            .min(budget)
            .max(1.0),
    );
    if !options.disable_optional_locks {
        options.max_stdout_bytes.get_or_insert(32_768);
    }
    options
        .truncate_stdout
        .get_or_insert(!options.disable_optional_locks);
    if options.base_environment.is_none() {
        options.base_environment = current.child_environment.clone();
    }
    let env = options.env.get_or_insert_with(Default::default);
    env.insert("GIT_TERMINAL_PROMPT".into(), Some("0".into()));
    env.insert("GCM_INTERACTIVE".into(), Some("never".into()));
    Ok(())
}

pub(super) fn git_operation_timeout_from_ms(milliseconds: f64) -> Duration {
    if !milliseconds.is_finite() {
        return MIN_OPERATION_TIMEOUT;
    }
    let seconds = (milliseconds / 1_000.0).clamp(0.0, MAX_OPERATION_TIMEOUT.as_secs_f64());
    Duration::try_from_secs_f64(seconds).unwrap_or(MIN_OPERATION_TIMEOUT)
}

pub async fn with_git_operation_with_environment<T, Fut>(
    root: &str,
    caller: Option<&AbortSignal>,
    timeout: Option<Duration>,
    mutation: bool,
    child_environment: Option<ChildEnvironment>,
    operation: impl FnOnce(CancellationToken) -> Fut,
) -> ExecutorResult<T>
where
    Fut: Future<Output = ExecutorResult<T>>,
{
    let timeout = timeout
        .unwrap_or(Duration::from_millis(GIT_OPERATION_TIMEOUT_MS))
        .clamp(MIN_OPERATION_TIMEOUT, MAX_OPERATION_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let signal = caller.map_or_else(CancellationToken::new, |caller| {
        caller.token().child_token()
    });
    let operation_state = Rc::new(GitOperation {
        signal: signal.clone(),
        caller: caller.cloned(),
        deadline_fired: Cell::new(false),
        deadline,
        root: RefCell::new(root.to_owned()),
        child_environment,
        pending: Cell::new(0),
        settled: Notify::new(),
        closed: Cell::new(false),
        output_truncated: Cell::new(false),
        mutation_dispatched: Cell::new(false),
        protected: RefCell::default(),
    });
    let timer = StopTimer(tokio::task::spawn_local({
        let scope = operation_state.clone();
        async move {
            sleep_until(deadline).await;
            if !scope.signal.is_cancelled() {
                scope.deadline_fired.set(true);
                scope.signal.cancel();
            }
        }
    }));
    let result = CURRENT.scope(operation_state.clone(), async {
        operation_state.check_cancelled()?;
        let result = operation(signal.clone()).await.map_err(|error| {
            if error.downcast_ref::<GitDomainError>().is_some_and(|error| error.code == "MUTATION_OUTCOME_UNKNOWN") {
                return error;
            }
            if mutation && operation_state.mutation_dispatched.get()
                && (signal.is_cancelled() || is_git_cancellation(error.as_ref()))
            {
                return GitServiceError::new(
                    GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN,
                    "Git mutation was interrupted after dispatch. Inspect the repository before trying again.",
                ).into();
            }
            error
        });
        settle_git_processes().await;
        result
    }).await;
    drop(timer);
    if result.is_ok() && !mutation {
        operation_state.check_cancelled()?;
    }
    result
}

struct StopTimer(JoinHandle<()>);

impl Drop for StopTimer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) fn check_git_cancelled(signal: &CancellationToken) -> ExecutorResult<()> {
    check_cancelled(Some(signal))
}

pub(super) fn check_git_operation_cancelled(
    fallback: Option<&CancellationToken>,
) -> ExecutorResult<()> {
    if let Some(scope) = current() {
        return scope.check_cancelled();
    }
    check_cancelled(fallback)
}

pub fn is_git_cancellation(error: &(dyn std::error::Error + 'static)) -> bool {
    is_abort_error(error)
        || is_timeout_error(error)
        || error
            .downcast_ref::<GitProcessError>()
            .is_some_and(|error| error.aborted == Some(true) || error.timed_out == Some(true))
        || error
            .downcast_ref::<GhProcessError>()
            .is_some_and(|error| error.aborted || error.timed_out)
        || error
            .downcast_ref::<GitServiceError>()
            .is_some_and(|error| error.code == GitServiceErrorCode::GIT_TIMEOUT)
}

pub(crate) fn git_operation_signal() -> Option<CancellationToken> {
    current().map(|context| context.signal.clone())
}

pub(super) fn git_operation_deadline() -> Option<Instant> {
    current().map(|context| context.deadline)
}

pub(crate) fn mark_git_mutation_dispatched() {
    if let Some(current) = current() {
        current.mutation_dispatched.set(true);
    }
}

pub fn git_mutation_dispatched() -> bool {
    current().is_some_and(|context| context.mutation_dispatched.get())
}

pub async fn settle_git_processes() {
    if let Some(current) = current() {
        current.closed.set(true);
        while current.pending.get() != 0 {
            current.settled.notified().await;
        }
    }
}

struct PendingProcess(Rc<GitOperation>);

impl Drop for PendingProcess {
    fn drop(&mut self) {
        let operation = &self.0;
        operation.pending.set(operation.pending.get() - 1);
        operation.settled.notify_one();
    }
}

pub(crate) fn track_git_process<T: 'static>(
    future: impl Future<Output = ExecutorResult<T>> + 'static,
) -> impl Future<Output = ExecutorResult<T>> {
    let task = if let Some(current) = current() {
        current.pending.set(current.pending.get() + 1);
        let pending = PendingProcess(current.clone());
        tokio::task::spawn_local(CURRENT.scope(current, async move {
            let _pending = pending;
            future.await
        }))
    } else {
        tokio::task::spawn_local(future)
    };
    async move { task.await? }
}

pub(crate) struct ScopedGitOptions {
    pub options: GitCommandOptions,
    pub context_signal: Option<CancellationToken>,
}

pub(crate) fn git_operation_options(
    mut options: GitCommandOptions,
) -> Result<ScopedGitOptions, GitServiceError> {
    let context_signal = if let Some(current) = current() {
        scoped_option(&current, &mut options)?;
        Some(current.signal.clone())
    } else {
        None
    };
    Ok(ScopedGitOptions {
        options,
        context_signal,
    })
}

pub async fn assert_git_working_path(file_path: &str) -> ExecutorResult<()> {
    if let Some(current) = current() {
        current.check_cancelled()?;
        let root = current.root.borrow().clone();
        let real = resolve_real_within_base(&root, file_path).await?;
        current.protected.borrow().admit(real)?;
    }
    Ok(())
}

pub async fn protect_git_operation(roots: &ProtectedRoots) -> ExecutorResult<()> {
    if let Some(current) = current() {
        let canonical = roots.canonical().await?;
        *current.protected.borrow_mut() = canonical;
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct GitProtectedPaths {
    toplevel: String,
    policy: CanonicalProtectedRoots,
}

impl GitProtectedPaths {
    pub fn contains(&self, git_path: &str) -> bool {
        !self.policy.is_empty()
            && self.policy.contains(&native::join(&[
                &self.toplevel,
                &git_path.replace('/', native::SEP),
            ]))
    }

    pub fn covers_everything(&self) -> bool {
        !self.policy.is_empty() && self.policy.contains(&self.toplevel)
    }

    pub fn exclusions(&self) -> Vec<String> {
        self.exclusions_with(CASE_INSENSITIVE_PATHS)
    }

    pub fn inclusions(&self) -> Vec<String> {
        inclusions(self.patterns())
    }

    fn exclusions_with(&self, case_insensitive: bool) -> Vec<String> {
        let icase = if case_insensitive { ",icase" } else { "" };
        let mut exclusions: Vec<_> = self
            .patterns()
            .into_iter()
            .map(|pattern| {
                format!(
                    ":(top,exclude,glob{icase}){}",
                    without_literal_prefix(&pattern, case_insensitive)
                )
            })
            .collect();
        exclusions.sort();
        exclusions.dedup();
        exclusions
    }

    fn patterns(&self) -> Vec<String> {
        let mut patterns = self.secret_file_patterns();
        for root in self.policy.subtrees() {
            if is_within_real_path(&self.toplevel, root) {
                let subtree = escape_glob(&self.git_relative(root));
                if !subtree.is_empty() {
                    patterns.push(subtree.clone());
                }
                patterns.push(subtree_contents(&subtree));
            }
        }
        patterns
    }

    fn secret_file_patterns(&self) -> Vec<String> {
        let mut patterns = Vec::new();
        for scope in self.policy.secret_file_scopes() {
            let base = if is_within_real_path(&self.toplevel, scope) {
                let relative = self.git_relative(scope);
                if relative.is_empty() {
                    String::new()
                } else {
                    format!("{}/", escape_glob(&relative))
                }
            } else if is_within_real_path(scope, &self.toplevel) {
                String::new()
            } else {
                continue;
            };
            for family in self.policy.secret_file_families() {
                let name = escape_glob(family.name);
                patterns.push(format!("{base}**/{name}"));
                patterns.push(format!("{base}**/{name}{QUARANTINE_INFIX}*"));
                patterns.push(format!("{base}**/.{name}.*.tmp"));
            }
        }
        patterns
    }

    async fn tracks_secret_file_below(
        &self,
        project: &str,
        reals: &[String],
    ) -> ExecutorResult<bool> {
        let mut args: Vec<String> = ["ls-files", "-z", "--cached", "--full-name", "--"]
            .map(str::to_owned)
            .into();
        args.extend(inclusions(self.secret_file_patterns()));
        let output = super::run::run_git(
            project,
            args,
            super::run::read_only_git_options(GitCommandOptions::default()),
        )
        .await?;
        Ok(output
            .stdout
            .split('\0')
            .filter(|path| !path.is_empty())
            .any(|path| {
                let path = native::join(&[&self.toplevel, &path.replace('/', native::SEP)]);
                self.policy.contains(&path)
                    && reals.iter().any(|real| is_within_real_path(real, &path))
            }))
    }

    fn git_relative(&self, path: &str) -> String {
        native::relative(native::SEP, &self.toplevel, path).replace(native::SEP, "/")
    }
}

fn inclusions(patterns: Vec<String>) -> Vec<String> {
    let icase = if CASE_INSENSITIVE_PATHS { ",icase" } else { "" };
    patterns
        .into_iter()
        .map(|pattern| format!(":(top,glob{icase}){pattern}"))
        .collect()
}

fn subtree_contents(subtree: &str) -> String {
    if subtree.is_empty() {
        "**".into()
    } else {
        format!("{subtree}/**")
    }
}

fn without_literal_prefix(pattern: &str, case_insensitive: bool) -> String {
    let mut characters = pattern.chars();
    match characters.next() {
        None | Some('*' | '?' | '[' | '\\') => pattern.to_owned(),
        Some(first) => {
            let rest = characters.as_str();
            if !first.is_ascii_alphanumeric() && !matches!(first, '.' | '_' | '-') {
                format!("\\{first}{rest}")
            } else if case_insensitive {
                format!("[{}]{rest}", first.to_ascii_lowercase())
            } else {
                format!("[{first}]{rest}")
            }
        }
    }
}

fn escape_glob(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '*' | '?' | '[' | ']' | '\\') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn current_policy() -> CanonicalProtectedRoots {
    current()
        .map(|current| current.protected.borrow().clone())
        .unwrap_or_default()
}

pub async fn git_protected_paths(project: &str) -> ExecutorResult<GitProtectedPaths> {
    let policy = current_policy();
    if policy.is_empty() {
        return Ok(GitProtectedPaths::default());
    }
    let output = super::run::run_git(
        project,
        vec!["rev-parse".into(), "--show-toplevel".into()],
        super::run::read_only_git_options(GitCommandOptions::default()),
    )
    .await?;
    let toplevel = realpath(git_output_line(&output.stdout))
        .await?
        .to_string_lossy()
        .into_owned();
    Ok(GitProtectedPaths { toplevel, policy })
}

async fn holds_protected_content(
    policy: &CanonicalProtectedRoots,
    real: &str,
) -> ExecutorResult<bool> {
    Ok(policy.contains(real)
        || policy.holds_protected_subtree(real)
        || policy.may_hold_secret_files(real)
            && is_directory(real).await?
            && holds_secret_file(policy, real).await?)
}

async fn is_directory(real: &str) -> ExecutorResult<bool> {
    match tokio::fs::symlink_metadata(real).await {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

async fn holds_secret_file(policy: &CanonicalProtectedRoots, real: &str) -> ExecutorResult<bool> {
    let mut scan = SecretFileScan::new(policy.clone(), real);
    loop {
        check_git_operation_cancelled(None)?;
        let (rest, search) = tokio::task::spawn_blocking(move || {
            let search = scan.advance(SECRET_SCAN_STEP_ENTRIES);
            (scan, search)
        })
        .await?;
        match search? {
            SecretFileSearch::Pending => scan = rest,
            SecretFileSearch::Found => return Ok(true),
            SecretFileSearch::Absent => return Ok(false),
        }
    }
}

pub async fn assert_git_pathspecs_unprotected<Path: AsRef<str>>(
    project: &str,
    paths: &[Path],
) -> ExecutorResult<()> {
    let policy = current_policy();
    if policy.is_empty() {
        return Ok(());
    }
    let repository = project;
    let project = realpath(project).await?.to_string_lossy().into_owned();
    let mut indexed = Vec::new();
    for path in paths {
        let entry = native::resolve(&project, &[path.as_ref()]);
        let parent = resolve_real_path(&native::dirname(&entry)).await?;
        let real = native::resolve(&parent, &[&native::basename(&entry)]);
        if holds_protected_content(&policy, &real).await? {
            return Err(protected_path().into());
        }
        if policy.may_hold_secret_files(&real) {
            indexed.push(real);
        }
    }
    if !indexed.is_empty()
        && git_protected_paths(repository)
            .await?
            .tracks_secret_file_below(repository, &indexed)
            .await?
    {
        return Err(protected_path().into());
    }
    Ok(())
}

pub async fn assert_git_tree_unprotected(path: &str) -> ExecutorResult<()> {
    let policy = current_policy();
    if policy.is_empty() {
        return Ok(());
    }
    let real = resolve_real_path(path).await?;
    if holds_protected_content(&policy, &real).await? {
        return Err(protected_path().into());
    }
    Ok(())
}

pub(crate) fn git_output_line(stdout: &str) -> &str {
    let line = stdout.strip_suffix('\n').unwrap_or(stdout);
    if cfg!(windows) {
        line.strip_suffix('\r').unwrap_or(line)
    } else {
        line
    }
}

pub fn protected_path() -> GitServiceError {
    GitServiceError::new(
        GitServiceErrorCode::GIT_OUTSIDE_BASE,
        "The path contains protected Garcon files.",
    )
}

pub fn restrict_git_working_root(root: String) {
    if let Some(current) = current() {
        *current.root.borrow_mut() = root;
    }
}

pub(super) fn mark_git_output_truncated() {
    if let Some(current) = current() {
        current.output_truncated.set(true);
    }
}

pub fn git_output_truncated() -> bool {
    current().is_some_and(|context| context.output_truncated.get())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use garcon_base::errors::{ErrorInput, SharedDiagnosticError, abort_error_with_message};
    use garcon_base::keyed_lock::KeyedLock;
    use garcon_interface::diagnostics::diagnostic_error_code;
    use tokio::sync::oneshot;
    use tokio::task::LocalSet;
    use tokio::time::timeout;

    use super::*;
    use crate::git::tests::with_git_operation;

    #[tokio::test]
    async fn exclusions_cover_mixed_case_names_only_where_paths_ignore_case() {
        let fixture = crate::git::git_fixture::GitFixture::with_commit().await;
        let toplevel = std::fs::canonicalize(fixture.path()).unwrap();
        let hidden = [
            "Config/Credentials/v1/synthetic.json",
            "Config/Executor-Secret.json",
            "Config/Api-Providers.json.Corrupt-synthetic",
            "Config/.Notifications.json.synthetic.TMP",
        ];
        for name in hidden.into_iter().chain(["Config/notes.json"]) {
            let path = toplevel.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "synthetic").unwrap();
        }
        let policy = garcon_base::private_file::host_protected_paths(
            toplevel.join("config").to_str().unwrap(),
            None,
        )
        .canonical()
        .await
        .unwrap();
        let protected = GitProtectedPaths {
            toplevel: toplevel.to_str().unwrap().into(),
            policy,
        };
        for case_insensitive in [true, false] {
            let exclusions = protected.exclusions_with(case_insensitive);
            let mut args = vec!["ls-files", "--others", "--", "."];
            args.extend(exclusions.iter().map(String::as_str));
            let listed = fixture.run(&args).await;
            assert!(listed.contains("Config/notes.json"), "{listed}");
            for name in hidden {
                if CASE_INSENSITIVE_PATHS && !case_insensitive {
                    continue;
                }
                assert_eq!(listed.contains(name), !case_insensitive, "{name}: {listed}");
            }
        }
        assert_eq!(
            protected.exclusions(),
            protected.exclusions_with(CASE_INSENSITIVE_PATHS)
        );
    }

    #[tokio::test]
    async fn an_unrelated_repository_has_no_protected_patterns() {
        let policy = garcon_base::private_file::host_protected_paths("/synthetic/config", None)
            .canonical()
            .await
            .unwrap();
        for (toplevel, unrelated) in [("/unrelated/project", true), ("/synthetic", false)] {
            let protected = GitProtectedPaths {
                toplevel: toplevel.into(),
                policy: policy.clone(),
            };
            assert_eq!(protected.inclusions().is_empty(), unrelated, "{toplevel}");
            assert_eq!(protected.exclusions().is_empty(), unrelated, "{toplevel}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn huge_finite_timeouts_have_a_bounded_deadline() {
        for timeout in [git_operation_timeout_from_ms(1e22), Duration::MAX] {
            LocalSet::new()
                .run_until(with_git_operation(
                    "/project",
                    None,
                    Some(timeout),
                    false,
                    |_| async {
                        assert_eq!(
                            git_operation_deadline().unwrap() - Instant::now(),
                            Duration::from_secs(1_000_000_000)
                        );
                        Ok(())
                    },
                ))
                .await
                .unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn relative_budgets_keep_the_default_floor_and_fractional_precision() {
        let minimum = Duration::from_millis(1);
        for (input, expected) in [
            (None, Duration::from_secs(30)),
            (Some(0.0), minimum),
            (Some(-0.0), minimum),
            (Some(-5.0), minimum),
            (Some(0.5), minimum),
            (Some(1.25), Duration::from_micros(1_250)),
            (Some(1.000_001), Duration::from_nanos(1_000_001)),
            (Some(f64::NAN), minimum),
            (Some(f64::INFINITY), minimum),
            (Some(f64::NEG_INFINITY), minimum),
        ] {
            LocalSet::new()
                .run_until(with_git_operation(
                    "/project",
                    None,
                    input.map(git_operation_timeout_from_ms),
                    false,
                    |_| async {
                        assert_eq!(git_operation_deadline().unwrap() - Instant::now(), expected);
                        Ok(())
                    },
                ))
                .await
                .unwrap();
        }
    }

    #[test]
    fn read_cancellation_recognizes_native_timeout_and_abort_flags() {
        use crate::git::service_errors::git_service_error;

        for (timed_out, aborted, expected) in [
            (Some(true), None, GitServiceErrorCode::GIT_TIMEOUT),
            (None, Some(true), GitServiceErrorCode::GIT_TIMEOUT),
            (
                Some(false),
                Some(false),
                GitServiceErrorCode::GIT_OPERATION_FAILED,
            ),
        ] {
            let error = GitProcessError {
                message: "native process failed".into(),
                code: Some(1),
                stdout: String::new(),
                stderr: String::new(),
                timed_out,
                aborted,
            };
            assert_eq!(
                is_git_cancellation(&error),
                expected == GitServiceErrorCode::GIT_TIMEOUT
            );
            let mapped = git_service_error(error.into());
            assert_eq!(
                mapped.downcast_ref::<GitServiceError>().unwrap().code,
                expected
            );
        }
    }

    #[tokio::test]
    async fn subprocess_output_bounds_remain_independent_of_the_serialized_result_limit() {
        LocalSet::new()
            .run_until(with_git_operation(
                "/project",
                None,
                None,
                false,
                |_| async {
                    for (readonly, bound, truncate, expected_bound, expected_truncate) in [
                        (true, None, None, None, false),
                        (
                            true,
                            Some(12 * 1024 * 1024),
                            None,
                            Some(12 * 1024 * 1024),
                            false,
                        ),
                        (false, None, None, Some(32_768), true),
                        (
                            false,
                            Some(8 * 1024 * 1024),
                            Some(false),
                            Some(8 * 1024 * 1024),
                            false,
                        ),
                    ] {
                        let command = git_operation_options(GitCommandOptions {
                            disable_optional_locks: readonly,
                            max_stdout_bytes: bound,
                            truncate_stdout: truncate,
                            ..Default::default()
                        })?
                        .options;
                        assert_eq!(command.max_stdout_bytes, expected_bound);
                        assert_eq!(command.truncate_stdout, Some(expected_truncate));
                    }
                    Ok(())
                },
            ))
            .await
            .unwrap();
    }

    fn abort_reason(message: &str) -> SharedDiagnosticError {
        SharedDiagnosticError::from_diagnostic(abort_error_with_message(message))
    }

    fn assert_caller_abort(error: Box<dyn std::error::Error>, reason: &SharedDiagnosticError) {
        use crate::git::service_errors::git_service_error;

        assert!(is_git_cancellation(error.as_ref()));
        assert_eq!(error.to_string(), reason.to_string());
        assert!(std::ptr::eq(
            error.source().unwrap(),
            std::error::Error::source(reason).unwrap(),
        ));
        let public = git_service_error(error);
        assert_eq!(
            public.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_TIMEOUT,
        );
        assert_eq!(public.to_string(), "Git operation expired or was cancelled");
    }

    #[tokio::test]
    async fn read_completion_rejects_cancellation_swallowed_by_a_fallback() {
        LocalSet::new()
            .run_until(async {
                let caller = &AbortSignal::new();
                let reason = abort_reason("Read cancelled");
                let supplied = reason.clone();
                let error = with_git_operation(
                    "/project",
                    Some(caller),
                    None,
                    false,
                    |signal| async move {
                        caller.abort(supplied);
                        assert!(check_cancelled(Some(&signal)).is_err());
                        Ok(false)
                    },
                )
                .await
                .unwrap_err();
                assert_caller_abort(error, &reason);
            })
            .await;
    }

    async fn cancel_during_native_settlement<T>(
        mutation: bool,
        reason: SharedDiagnosticError,
        accepted: T,
    ) -> ExecutorResult<T> {
        let caller = AbortSignal::new();
        let (entered, returned) = oneshot::channel();
        let (release, settled) = oneshot::channel();
        let operation = with_git_operation("/project", Some(&caller), None, mutation, |_| async {
            if mutation {
                mark_git_mutation_dispatched();
            }
            drop(track_git_process(async move {
                settled.await?;
                Ok(())
            }));
            entered.send(()).unwrap();
            Ok(accepted)
        });
        let (result, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(operation, async {
                returned.await.unwrap();
                caller.abort(reason);
                release.send(()).unwrap();
            })
        })
        .await
        .unwrap();
        result
    }

    #[tokio::test]
    async fn confirmed_mutation_results_survive_cancellation_during_native_settlement() {
        let accepted = Rc::new(serde_json::json!({ "success": true, "indexSynchronized": false }));
        let result = LocalSet::new()
            .run_until(cancel_during_native_settlement(
                true,
                abort_reason("Mutation reply cancelled"),
                accepted.clone(),
            ))
            .await;
        assert!(Rc::ptr_eq(&result.unwrap(), &accepted));
    }

    #[tokio::test]
    async fn read_completion_checks_cancellation_after_native_processes_settle() {
        let reason = abort_reason("Read cancelled during settlement");
        let error = LocalSet::new()
            .run_until(cancel_during_native_settlement(false, reason.clone(), true))
            .await
            .unwrap_err();
        assert_caller_abort(error, &reason);
    }

    #[tokio::test]
    async fn unconfirmed_dispatched_mutations_retain_their_uncertain_outcome() {
        let caller = AbortSignal::new();
        let error = LocalSet::new()
            .run_until(with_git_operation::<(), _>(
                "/project",
                Some(&caller),
                None,
                true,
                |_| async {
                    mark_git_mutation_dispatched();
                    caller.abort(abort_reason("Mutation cancelled"));
                    caller.throw_if_aborted()
                },
            ))
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN,
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_later_caller_abort_cannot_replace_the_scopes_deadline_reason() {
        let caller = &AbortSignal::new();
        let error = LocalSet::new()
            .run_until(with_git_operation(
                "/project",
                Some(caller),
                Some(Duration::from_millis(1)),
                false,
                |signal| async move {
                    signal.cancelled().await;
                    caller.abort(abort_reason("Late caller cancellation"));
                    Ok(())
                },
            ))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "The operation was aborted.");
    }

    #[tokio::test]
    async fn preaborted_git_scope_preserves_abort_metadata() {
        let signal = CancellationToken::new();
        signal.cancel();
        let caller = AbortSignal::from_token(signal);
        let result = LocalSet::new()
            .run_until(with_git_operation::<(), _>(
                "/",
                Some(&caller),
                None,
                false,
                |_| async {
                    panic!("preaborted operation must not run");
                },
            ))
            .await;
        let error = result.unwrap_err();
        assert_eq!(
            diagnostic_error_code(ErrorInput::Error(error.as_ref())),
            "AbortError"
        );
        assert!(is_git_cancellation(error.as_ref()));
        assert_eq!(error.to_string(), "The operation was aborted.");
    }

    #[tokio::test]
    async fn cancelled_repository_lock_waiter_is_git_cancellation() {
        let lock = KeyedLock::new();
        let signal = CancellationToken::new();
        let (entered, entered_rx) = oneshot::channel();
        let (release, release_rx) = oneshot::channel();
        let owner = lock.run_exclusive(
            "repo",
            || async {
                entered.send(()).unwrap();
                release_rx.await.unwrap();
            },
            None,
        );
        let waiter = async {
            entered_rx.await.unwrap();
            let work = lock.run_exclusive(
                "repo",
                || async {
                    panic!("cancelled waiter must not acquire the lock");
                },
                Some(&signal),
            );
            tokio::pin!(work);
            assert!(futures::poll!(&mut work).is_pending());
            signal.cancel();
            let result: ExecutorResult<()> = work.await.map_err(Into::into);
            release.send(()).unwrap();
            result
        };
        let (owner, result) = timeout(Duration::from_secs(1), async {
            tokio::join!(owner, waiter)
        })
        .await
        .unwrap();
        owner.unwrap();
        let error = result.unwrap_err();
        assert_eq!(
            diagnostic_error_code(ErrorInput::Error(error.as_ref())),
            "AbortError"
        );
        assert!(is_git_cancellation(error.as_ref()));
        assert_eq!(error.to_string(), "The operation was aborted.");
    }
}
