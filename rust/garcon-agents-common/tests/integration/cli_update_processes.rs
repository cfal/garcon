#![cfg(unix)]

use std::{
    cell::{Cell, RefCell},
    fs,
    future::Future,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_agents_common::cli_update::{
    bounded_command::{BoundedCommandOptions, output_lines, run_bounded_command},
    cli_probe::find_executable,
    cli_update_service::{
        CliUpdateService, CliUpdateServiceOptions, CliUpdateTarget, NativeReleaseSource,
    },
    install_resolution::{
        CliInstallContext, CliInstallDefinition, HomebrewKeg, LatestVersionSource,
        NativeCliInstaller, homebrew_keg_from_command_path, npm_global_prefix_from_command_path,
        resolve_cli_installation,
    },
    installer_environment::Environment,
};
use garcon_base::panic_containment::test_fault;
use garcon_cases::fixtures::write_executable;
use garcon_contract::agent_cli_update::{
    AgentCliInstallMethod as Method, AgentCliUpdateRunState as State, AgentCliUpdateStatus,
    AgentCliVersionAdvisory as Advisory, parse_agent_cli_update_status,
};
use garcon_interface::{
    cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates},
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::{AgentEnvironmentReader, AgentLogger},
    resources::ExecutorResult,
};
use garcon_js::{
    clock::{Clock, ManualClock},
    json::Opaque,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use tokio::{
    sync::oneshot,
    task::LocalSet,
    time::{sleep, timeout},
};

const PACKAGE: &str = "@anthropic-ai/claude-code";
const BEFORE: &str = "2.1.238";
const AFTER: &str = "2.1.300";
const TIMESTAMP: &str = "2026-11-20T00:00:00.000Z";

fn pathstr(path: &Path) -> &str {
    path.to_str().unwrap()
}
fn quoted(path: &Path) -> String {
    format!("'{}'", pathstr(path).replace('\'', "'\\''"))
}

fn script(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_executable(path, format!("#!/bin/sh\n{body}\n"), 0o755).unwrap();
}

fn link(real: &Path, launcher: &Path) {
    fs::create_dir_all(launcher.parent().unwrap()).unwrap();
    symlink(real, launcher).unwrap();
}

struct Fixture {
    root: TempDir,
    launcher: PathBuf,
    real: PathBuf,
    version: PathBuf,
    env: Environment,
    updated: Rc<Cell<u32>>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let tools = root.path().join("tools");
        fs::create_dir(&tools).unwrap();
        for command in ["cat", "mv", "rm", "seq", "sleep", "touch"] {
            symlink(Path::new("/usr/bin").join(command), tools.join(command)).unwrap();
        }
        let prefix = root.path().join("npm-prefix");
        let package = prefix.join("lib/node_modules").join(PACKAGE);
        let real = package.join("cli.sh");
        let version = package.join("VERSION");
        script(&real, &format!("cat {}", quoted(&version)));
        fs::write(&version, format!("{BEFORE} (Synthetic CLI)\n")).unwrap();
        let launcher = prefix.join("bin/claude");
        link(&real, &launcher);
        let env = Environment::from([
            ("PATH".into(), pathstr(&tools).into()),
            ("HOME".into(), pathstr(root.path()).into()),
        ]);
        Self {
            root,
            launcher,
            real,
            version,
            env,
            updated: Rc::new(Cell::new(0)),
        }
    }

    fn at(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn npm(&self, latest: &str, install: &str) {
        script(
            &self.at("tools/npm"),
            &format!(
                "echo \"$@\" >> {}\ncase \"$1\" in\nview) echo '\"{latest}\"' ;;\ninstall) {install} ;;\nesac",
                quoted(&self.at("npm.log")),
            ),
        );
    }

    fn install(&self, after: &str) -> String {
        // A later install must not expose an empty version file to a running probe.
        let next = quoted(&self.version.with_extension("next"));
        let version = quoted(&self.version);
        format!(
            "echo 'added 1 package'; printf '%s\\n' '{after} (Synthetic CLI)' > {next} && mv -f {next} {version}"
        )
    }

    // Installs the npm of `fixtures/vanishing-npm.sh`, shared with the oracle.
    fn vanishing_npm(&self) {
        let npm = self.at("tools/npm");
        write_executable(&npm, include_bytes!("../fixtures/vanishing-npm.sh"), 0o755).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.at("npm.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn command(&self) -> String {
        format!(
            "npm install -g --prefix {} --allow-scripts={PACKAGE} {PACKAGE}@latest",
            self.at("npm-prefix").display()
        )
    }

    fn service(&self) -> CliUpdateService {
        self.service_for(pathstr(&self.launcher), false)
    }

    fn service_with_held_target(&self) -> (CliUpdateService, impl FnOnce()) {
        let (release, held) = oneshot::channel();
        let held = RefCell::new(Some(held));
        let calls = Rc::new(Cell::new(0));
        let mut options = self.options_for(pathstr(&self.launcher), false);
        let target = options.target;
        options.target = Rc::new({
            let calls = calls.clone();
            move || {
                calls.set(calls.get() + 1);
                let held = held.borrow_mut().take();
                let target = target();
                async move {
                    if let Some(held) = held {
                        held.await?;
                    }
                    target.await
                }
                .boxed_local()
            }
        });
        (CliUpdateService::new(options), move || {
            assert_eq!(calls.get(), 1, "both requests must share one resolution");
            release.send(()).unwrap();
        })
    }

    fn service_for(&self, command: &str, bundled: bool) -> CliUpdateService {
        CliUpdateService::new(self.options_for(command, bundled))
    }

    fn options_for(&self, command: &str, bundled: bool) -> CliUpdateServiceOptions {
        let command = command.to_owned();
        let env = self.env.clone();
        let updated = self.updated.clone();
        CliUpdateServiceOptions {
            label: "Synthetic CLI".into(),
            definition: definition(),
            target: Rc::new(move || {
                let command = command.clone();
                async move { Ok(CliUpdateTarget { command, bundled }) }.boxed_local()
            }),
            environment: Rc::new(move || Ok(env.clone())),
            native_release: Rc::new(|| {
                async {
                    Ok(NativeReleaseSource {
                        key: "native".into(),
                        lookup: Box::new(|| async { Ok(None) }.boxed_local()),
                    })
                }
                .boxed_local()
            }),
            on_updated: Some(Rc::new(move || updated.set(updated.get() + 1))),
            logger: Rc::new(SilentLogger),
            clock: Some(Rc::new(ManualClock::new(
                garcon_js::date_parse::date_parse(TIMESTAMP).unwrap(),
            ))),
        }
    }
}

async fn join_held<F: Future>(
    first: F,
    second: F,
    release: impl FnOnce(),
) -> (F::Output, F::Output) {
    let mut first = std::pin::pin!(first);
    assert!(futures::poll!(&mut first).is_pending());
    let mut second = std::pin::pin!(second);
    assert!(futures::poll!(&mut second).is_pending());
    release();
    tokio::join!(first, second)
}

#[tokio::test]
async fn status_and_start_update_capture_the_target_before_yielding() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            for start in [false, true] {
                let captured = Rc::new(RefCell::new(Vec::new()));
                let gate = Rc::new(tokio::sync::Notify::new());
                let mut options = fixture.options_for(pathstr(&fixture.launcher), false);
                let environment = options.environment;
                options.environment = Rc::new({
                    let captured = captured.clone();
                    move || {
                        captured.borrow_mut().push("environment");
                        environment()
                    }
                });
                options.target = Rc::new({
                    let captured = captured.clone();
                    let gate = gate.clone();
                    move || {
                        let captured = captured.clone();
                        let gate = gate.clone();
                        async move {
                            captured.borrow_mut().push("target");
                            gate.notified().await;
                            Err("target resolution stopped by fixture".into())
                        }
                        .boxed_local()
                    }
                });
                let service = CliUpdateService::new(options);
                let mut request = std::pin::pin!(async {
                    if start {
                        service.start_update().await
                    } else {
                        service
                            .status(AgentCliUpdateStatusRequest {
                                refresh: false,
                                signal: None,
                            })
                            .await
                    }
                });
                assert!(futures::poll!(&mut request).is_pending());
                assert_eq!(
                    *captured.borrow(),
                    ["environment", "target"],
                    "start={start} must enter target resolution before its first suspension"
                );
                gate.notify_one();
                assert_eq!(
                    request.await.unwrap_err().to_string(),
                    "target resolution stopped by fixture"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn run_snapshot_publication_yields_after_inspection() {
    struct InspectionClock {
        reads: Cell<u32>,
        observer_ran: Rc<Cell<bool>>,
        observed_at_publication: Cell<Option<bool>>,
        now: i64,
    }

    impl Clock for InspectionClock {
        fn now_ms(&self) -> i64 {
            let read = self.reads.get();
            self.reads.set(read + 1);
            match read {
                // The inspection stamps checked_at before returning its snapshot.
                0 => {
                    let observer_ran = self.observer_ran.clone();
                    tokio::task::spawn_local(async move { observer_ran.set(true) });
                }
                // Publication stamps the started_at time.
                1 => self
                    .observed_at_publication
                    .set(Some(self.observer_ran.get())),
                _ => {}
            }
            self.now
        }
    }

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(BEFORE, "exit 91");
            let clock = Rc::new(InspectionClock {
                reads: Cell::new(0),
                observer_ran: Rc::new(Cell::new(false)),
                observed_at_publication: Cell::new(None),
                now: garcon_js::date_parse::date_parse(TIMESTAMP).unwrap(),
            });
            let mut options = fixture.options_for(pathstr(&fixture.launcher), false);
            options.clock = Some(clock.clone());
            let status = CliUpdateService::new(options).start_update().await.unwrap();
            assert_eq!(status.run.state, State::Succeeded);
            assert_eq!(
                clock.observed_at_publication.get(),
                Some(true),
                "the run snapshot must publish after the work queued by inspection"
            );
        })
        .await;
}

#[tokio::test]
async fn a_failed_environment_read_rejects_status_and_update_before_target_resolution() {
    use garcon_agents_common::environment::read_environment::read_environment;

    struct Reader {
        fail: Cell<bool>,
        reads: Cell<usize>,
    }
    impl AgentEnvironmentReader for Reader {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            assert_eq!(name, "CLAUDE_CONFIG_DIR");
            self.reads.set(self.reads.get() + 1);
            if self.fail.get() {
                return Err(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::UNAVAILABLE,
                    "synthetic environment read failed",
                    true,
                    None,
                )
                .into());
            }
            Ok(None)
        }
    }

    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let reader = Rc::new(Reader { fail: Cell::new(true), reads: Cell::new(0) });
        let target_reads = Rc::new(Cell::new(0));
        let mut options = fixture.options_for(pathstr(&fixture.launcher), true);
        let environment = options.environment;
        options.environment = {
            let reader = reader.clone();
            Rc::new(move || {
                read_environment(reader.as_ref(), "CLAUDE_CONFIG_DIR")?;
                environment()
            })
        };
        let target = options.target;
        options.target = {
            let target_reads = target_reads.clone();
            Rc::new(move || {
                target_reads.set(target_reads.get() + 1);
                target()
            })
        };
        let service = CliUpdateService::new(options);
        assert_eq!(reader.reads.get(), 0);
        let status_request = AgentCliUpdateStatusRequest { refresh: false, signal: None };
        let failure = |result: ExecutorResult<AgentCliUpdateStatus>| {
            let failure = result.unwrap_err();
            let error = failure.downcast_ref::<AgentIntegrationError>().expect("typed environment error");
            assert_eq!(error.code, AgentIntegrationErrorCode::UNAVAILABLE);
            assert_eq!(error.message, "synthetic environment read failed");
            assert!(error.retryable);
            json!({"code":error.code.as_str(),"message":error.message,"retryable":error.retryable})
        };
        let inspection = failure(service.status(status_request).await);
        let update = failure(service.start_update().await);
        assert_eq!(target_reads.get(), 0);
        reader.fail.set(false);
        let recovery = status(&service, false).await;
        assert_eq!(recovery.run.state, State::Idle);
        assert_eq!(reader.reads.get(), 3);
        assert_eq!(target_reads.get(), 1);

        let oracle = tokio::process::Command::new("bun")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/cli-update.ts"))
            .arg(fixture.root.path())
            .arg("environment-error")
            .output()
            .await
            .unwrap();
        assert!(oracle.status.success(), "{}", String::from_utf8_lossy(&oracle.stderr));
        let actual = json!({
            "inspection":inspection,"update":update,"recovery":recovery.run.state,
            "environmentReads":reader.reads.get(),"targetReads":target_reads.get()
        });
        assert_eq!(serde_json::to_vec(&actual).unwrap(), oracle.stdout);
    }).await;
}

fn definition() -> CliInstallDefinition {
    CliInstallDefinition {
        package_name: PACKAGE.into(),
        native: NativeCliInstaller {
            owns_command_path: Rc::new(|path| path.contains("/.local/share/claude/")),
            args: vec!["update".into()],
            env: Some(Rc::new(|paths| {
                Environment::from([("SYNTHETIC_NATIVE_REAL".into(), paths.real.clone())])
            })),
        },
    }
}

#[test]
fn executable_lookup_uses_bun_path_precedence_and_absolute_spelling() {
    let fixture = Fixture::new();
    let executable = fixture.at("tools/synthetic-cli");
    script(&executable, "exit 0");
    let env = Environment::from([("Path".into(), pathstr(&fixture.at("tools")).into())]);
    assert_eq!(
        find_executable("synthetic-cli", &env).as_deref(),
        Some(pathstr(&executable))
    );
    let mut empty_path = env.clone();
    empty_path.insert("PATH".into(), String::new());
    assert_eq!(find_executable("synthetic-cli", &empty_path), None);
    let double_slash = format!("/{}", executable.display());
    assert_eq!(
        find_executable(&double_slash, &Environment::new()).as_deref(),
        Some(pathstr(&executable))
    );
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o010)).unwrap();
    assert_eq!(find_executable("synthetic-cli", &env), None);
}

struct SilentLogger;
impl AgentLogger for SilentLogger {
    fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
}

async fn status(service: &CliUpdateService, refresh: bool) -> AgentCliUpdateStatus {
    service
        .status(AgentCliUpdateStatusRequest {
            refresh,
            signal: None,
        })
        .await
        .unwrap()
}

async fn settled(service: &CliUpdateService) -> AgentCliUpdateStatus {
    timeout(Duration::from_secs(10), async {
        loop {
            let status = status(service, false).await;
            if status.run.state != State::Running {
                return status;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn resolve(
    fixture: &Fixture,
    command: &str,
    platform: &str,
) -> garcon_agents_common::cli_update::install_resolution::CliInstallation {
    resolve_cli_installation(
        &definition(),
        CliInstallContext {
            command,
            env: &fixture.env,
            platform,
        },
    )
    .await
}

#[tokio::test]
async fn reports_a_command_that_is_not_on_path_as_missing() {
    let fixture = Fixture::new();
    let missing = resolve(&fixture, "synthetic-missing-cli", "linux").await;
    assert_eq!(missing.method, Method::Missing);
    assert!(missing.paths.is_none() && missing.update.is_none());
}

#[tokio::test]
async fn offers_the_npm_command_for_manual_use_when_npm_is_not_on_path() {
    let fixture = Fixture::new();
    let manual = resolve(&fixture, pathstr(&fixture.launcher), "linux").await;
    assert_eq!(manual.method, Method::Npm);
    assert!(manual.update.is_none());
    assert_eq!(manual.manual_command, Some(fixture.command()));
}

#[tokio::test]
async fn prefers_npm_ownership_over_a_native_looking_launcher() {
    let fixture = Fixture::new();
    fixture.npm(AFTER, "exit 0");
    let launcher = fixture.at(".local/share/claude/npm-looking-native");
    link(&fixture.real, &launcher);
    let npm = resolve(&fixture, pathstr(&launcher), "linux").await;
    assert_eq!(npm.method, Method::Npm);
}

#[tokio::test]
async fn updates_an_npm_global_install_in_its_own_prefix() {
    let fixture = Fixture::new();
    fixture.npm(AFTER, "exit 0");
    let npm = resolve(&fixture, pathstr(&fixture.launcher), "linux").await;
    assert_eq!(npm.method, Method::Npm);
    let action = npm.update.unwrap();
    assert_eq!(action.command, fixture.command());
    assert_eq!(action.executable, pathstr(&fixture.at("tools/npm")));
    assert!(action.env.is_empty());
    assert_eq!(
        action.args,
        [
            "install",
            "-g",
            "--prefix",
            pathstr(&fixture.at("npm-prefix")),
            &format!("--allow-scripts={PACKAGE}"),
            &format!("{PACKAGE}@latest")
        ]
    );
    assert_eq!(
        action.lock_key,
        format!(
            "npm-global:{}",
            fixture
                .at("npm-prefix")
                .display()
                .to_string()
                .to_lowercase()
        )
    );
}

#[tokio::test]
async fn updates_a_native_install_through_its_own_launcher() {
    let fixture = Fixture::new();
    let native = fixture.at(".local/share/claude/versions/2.1.238");
    script(&native, "echo 2.1.238");
    let launcher = fixture.at(".local/bin/claude");
    link(&native, &launcher);
    let owned = resolve(&fixture, pathstr(&launcher), "linux").await;
    assert_eq!(owned.method, Method::Native);
    let paths = owned.paths.unwrap();
    assert_eq!(paths.resolved, pathstr(&launcher));
    assert_eq!(paths.real, pathstr(&native));
    assert_eq!(owned.latest_version, LatestVersionSource::Native);
    let action = owned.update.unwrap();
    assert_eq!(action.executable, pathstr(&launcher));
    assert_eq!(action.env["SYNTHETIC_NATIVE_REAL"], pathstr(&native));
    assert_eq!(action.args, ["update"]);
    assert_eq!(action.command, format!("{} update", launcher.display()));
}

#[tokio::test]
async fn quotes_display_commands_for_the_platform_shell() {
    let fixture = Fixture::new();
    let spaced = fixture.at(".local/share/claude/it's here/claude");
    script(&spaced, "exit 0");
    assert_eq!(
        resolve(&fixture, pathstr(&spaced), "linux")
            .await
            .update
            .unwrap()
            .command,
        format!("{} update", quoted(&spaced))
    );
    assert_eq!(
        resolve(&fixture, pathstr(&spaced), "win32")
            .await
            .update
            .unwrap()
            .command,
        format!("& '{}' update", pathstr(&spaced).replace('\'', "''"))
    );
}

#[tokio::test]
async fn leaves_mise_installs_and_unrecognized_locations_to_the_user() {
    let fixture = Fixture::new();
    for path in [
        ".local/share/mise/installs/claude/2.1.238/bin/claude",
        "opt/claude",
    ] {
        let program = fixture.at(path);
        script(&program, "echo 2.1.238");
        let installation = resolve(&fixture, pathstr(&program), "linux").await;
        assert_eq!(installation.method, Method::Unmanaged);
        assert!(installation.update.is_none() && installation.manual_command.is_none());
    }
}

#[tokio::test]
async fn updates_bun_globals_and_approves_pnpm_builds_on_pnpm_10_4_or_newer() {
    let fixture = Fixture::new();
    for (executable, path, method, expected) in [
        ("bun", ".bun/bin/claude", Method::Bun, vec!["i", "-g"]),
        (
            "pnpm",
            ".local/share/pnpm/claude",
            Method::Pnpm,
            vec!["add", "-g", "--allow-build=@anthropic-ai/claude-code"],
        ),
    ] {
        script(&fixture.at(&format!("tools/{executable}")), "echo 10.4.1");
        let program = fixture.at(path);
        script(&program, "echo 2.1.238");
        let installation = resolve(&fixture, pathstr(&program), "linux").await;
        assert_eq!(installation.method, method);
        let action = installation.update.unwrap();
        assert_eq!(action.args[..action.args.len() - 1], expected);
        assert_eq!(action.args.last().unwrap(), &format!("{PACKAGE}@latest"));
        assert_eq!(action.lock_key, format!("{executable}-global"));
        if method == Method::Bun {
            assert_eq!(action.command, format!("bun i -g {PACKAGE}@latest"));
        }
    }
}

#[tokio::test]
async fn resolves_yarn_global_installers() {
    let fixture = Fixture::new();
    script(&fixture.at("tools/yarn"), "exit 0");
    let program = fixture.at(".config/yarn/global/node_modules/claude");
    script(&program, "echo 2.1.238");
    let installation = resolve(&fixture, pathstr(&program), "linux").await;
    assert_eq!(installation.method, Method::Yarn);
    assert_eq!(
        installation.update.unwrap().args,
        ["global", "add", &format!("{PACKAGE}@latest")]
    );
}

#[tokio::test]
async fn upgrades_a_homebrew_keg_with_the_keg_prefix_brew() {
    let fixture = Fixture::new();
    let brew = fixture.at("homebrew/bin/brew");
    script(&brew, "exit 0");
    let keg = fixture.at("homebrew/Caskroom/claude-code/2.1.238/claude");
    script(&keg, "echo 2.1.238");
    let installation = resolve(&fixture, pathstr(&keg), "linux").await;
    assert_eq!(installation.method, Method::Homebrew);
    assert_eq!(
        installation.latest_version,
        LatestVersionSource::Homebrew {
            brew: pathstr(&brew).into(),
            name: "claude-code".into(),
            cask: true
        }
    );
    let action = installation.update.unwrap();
    assert_eq!(action.executable, pathstr(&brew));
    assert_eq!(action.args, ["upgrade", "--cask", "claude-code"]);
    assert_eq!(action.command, "brew upgrade --cask claude-code");
}

#[test]
fn proves_npm_prefixes_and_homebrew_kegs_from_real_paths() {
    for (path, prefix) in [
        (
            "/usr/local/lib/node_modules/@openai/codex/bin/codex.js",
            Some("/usr/local"),
        ),
        (
            "/repo/node_modules/x/lib/node_modules/@openai/codex/bin/codex.js",
            None,
        ),
        (
            "/home/u/.local/share/mise/installs/codex/1.0.0/lib/node_modules/@openai/codex/bin/codex.js",
            None,
        ),
        (
            "/home/u/.local/share/mise/installs/node/22.0.0/lib/node_modules/@openai/codex/bin/codex.js",
            Some("/home/u/.local/share/mise/installs/node/22.0.0"),
        ),
    ] {
        assert_eq!(
            npm_global_prefix_from_command_path(path, "@openai/codex").as_deref(),
            prefix
        );
    }
    assert_eq!(
        homebrew_keg_from_command_path("/opt/homebrew/Cellar/codex/0.169.0/bin/codex"),
        Some(HomebrewKeg {
            prefix: "/opt/homebrew".into(),
            name: "codex".into(),
            cask: false
        })
    );
    assert_eq!(homebrew_keg_from_command_path("/usr/local/bin/codex"), None);
}

#[tokio::test]
async fn keeps_the_end_of_each_stream_within_its_byte_budget() {
    let env = Environment::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let result = run_bounded_command(
        "/bin/sh",
        &[
            "-c".into(),
            "seq 1 5000; echo tail-line; seq 1 5000 >&2; echo error-tail >&2".into(),
        ],
        BoundedCommandOptions {
            env: &env,
            timeout: Duration::from_secs(10),
            max_output_bytes: 64,
            on_line: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, Some(0));
    assert!(
        result.truncated && result.stdout.len() <= 64 && result.stdout.ends_with("tail-line\n")
    );
    assert!(result.stderr.len() <= 64 && result.stderr.ends_with("error-tail\n"));
}

#[tokio::test]
async fn reports_redrawn_progress_as_separate_lines() {
    let env = Environment::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let lines = RefCell::new(Vec::new());
    let on_line = |line: &str| lines.borrow_mut().push(line.to_owned());
    run_bounded_command(
        "/bin/sh",
        &[
            "-c".into(),
            r"printf 'one\r\033[32mtwo\033[0m\nthree'".into(),
        ],
        BoundedCommandOptions {
            env: &env,
            timeout: Duration::from_secs(10),
            max_output_bytes: 1024,
            on_line: Some(&on_line),
        },
    )
    .await
    .unwrap();
    assert_eq!(lines.into_inner(), ["one", "two", "three"]);
    assert_eq!(output_lines("a\r\n\x1b[1G b  c \n\n"), ["a", "b c"]);
}

#[tokio::test]
async fn stops_the_whole_process_group_at_the_deadline() {
    let env = Environment::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let result = timeout(
        Duration::from_secs(3),
        run_bounded_command(
            "/bin/sh",
            &["-c".into(), "trap '' TERM; sleep 10 & wait".into()],
            BoundedCommandOptions {
                env: &env,
                timeout: Duration::from_millis(100),
                max_output_bytes: 1024,
                on_line: None,
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.exit_code, None);
    assert!(result.timed_out);
}

#[tokio::test]
async fn stops_a_command_at_its_deadline() {
    let env = Environment::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let result = timeout(
        Duration::from_secs(3),
        run_bounded_command(
            "/bin/sh",
            &["-c".into(), "exec sleep 10".into()],
            BoundedCommandOptions {
                env: &env,
                timeout: Duration::from_millis(50),
                max_output_bytes: 1024,
                on_line: None,
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.exit_code, None);
    assert!(result.timed_out);
}

#[tokio::test]
async fn reports_an_outdated_npm_install_with_the_command_that_updates_it() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, "exit 0");
            let service = fixture.service();
            let first = status(&service, false).await;
            assert_eq!(first.cli_label, "Synthetic CLI");
            assert_eq!(first.install_method, Method::Npm);
            assert_eq!(first.install_path.as_deref(), Some(pathstr(&fixture.real)));
            assert_eq!(first.current_version.as_deref(), Some(BEFORE));
            assert_eq!(first.latest_version.as_deref(), Some(AFTER));
            assert_eq!(first.advisory, Advisory::BehindLatest);
            assert_eq!(first.update_command, Some(fixture.command()));
            assert!(first.can_update && first.message.is_none());
            assert_eq!(first.checked_at, TIMESTAMP);
            assert_eq!(first.run.state, State::Idle);
            assert!(first.run.started_at.is_none());
            assert!(first.run.finished_at.is_none());
            assert!(first.run.message.is_none());
            assert!(first.run.output.is_none());
            assert_eq!(
                fixture.calls(),
                [format!("view --global --json {PACKAGE}@latest version")]
            );
        })
        .await;
}

#[tokio::test]
async fn caches_the_latest_version_until_a_refresh() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, "exit 0");
            let service = fixture.service();
            status(&service, false).await;
            status(&service, false).await;
            assert_eq!(fixture.calls().len(), 1);
            status(&service, true).await;
            assert_eq!(fixture.calls().len(), 2);
        })
        .await;
}

#[tokio::test]
async fn updates_the_cli_and_verifies_the_installed_version() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.npm(AFTER, &fixture.install(AFTER));
        let service = fixture.service();
        let started = service.start_update().await.unwrap();
        assert_eq!(started.run.state, State::Running);
        assert_eq!(started.run.started_at.as_deref(), Some(TIMESTAMP));
        let terminal = settled(&service).await;
        assert_eq!(terminal.run.state, State::Succeeded);
        assert_eq!(terminal.run.message.as_deref(), Some("Updated Synthetic CLI to 2.1.300. Running chats keep the previous version; new sessions use the update."));
        assert!(terminal.run.output.unwrap().contains("added 1 package"));
        assert_eq!(terminal.current_version.as_deref(), Some(AFTER));
        assert_eq!(terminal.advisory, Advisory::Current);
        assert_eq!(fixture.updated.get(), 1);
        assert!(fixture.calls().contains(&fixture.command()[4..].to_owned()));
    }).await;
}

#[tokio::test]
async fn successful_update_does_not_read_the_clock_again_after_settlement() {
    struct CountingClock {
        reads: Cell<u32>,
        now: i64,
    }

    impl Clock for CountingClock {
        fn now_ms(&self) -> i64 {
            self.reads.set(self.reads.get() + 1);
            self.now
        }
    }

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let clock = Rc::new(CountingClock {
                reads: Cell::new(0),
                now: garcon_js::date_parse::date_parse(TIMESTAMP).unwrap(),
            });
            let mut options = fixture.options_for(pathstr(&fixture.launcher), false);
            options.clock = Some(clock.clone());
            let service = CliUpdateService::new(options);

            assert_eq!(
                service.start_update().await.unwrap().run.state,
                State::Running
            );
            assert_eq!(settled(&service).await.run.state, State::Succeeded);
            // Initial inspection, start, one installer output line, finish,
            // and the inspection that fetches the settled status.
            assert_eq!(clock.reads.get(), 5);
        })
        .await;
}

#[tokio::test]
async fn starts_one_run_for_concurrent_requests() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let (service, release) = fixture.service_with_held_target();
            let (first, second) =
                join_held(service.start_update(), service.start_update(), release).await;
            for result in [first.unwrap(), second.unwrap()] {
                assert_eq!(result.run.state, State::Running);
                assert_eq!(result.run.started_at.as_deref(), Some(TIMESTAMP));
            }
            assert_eq!(settled(&service).await.run.state, State::Succeeded);
            assert_eq!(
                fixture
                    .calls()
                    .iter()
                    .filter(|line| line.starts_with("install"))
                    .count(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn reports_a_failed_update_with_the_line_that_names_the_error() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(
                AFTER,
                "echo 'npm error synthetic install failure' >&2; echo 'try again' >&2; exit 3",
            );
            let service = fixture.service();
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            assert_eq!(terminal.current_version.as_deref(), Some(BEFORE));
            assert_eq!(terminal.run.state, State::Failed);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some("The update command exited with code 3: npm error synthetic install failure")
            );
            assert!(
                fixture
                    .calls()
                    .iter()
                    .any(|line| line.starts_with("install"))
            );
        })
        .await;
}

#[tokio::test]
async fn reports_an_update_that_left_the_old_version_in_place() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(BEFORE));
            let service = fixture.service();
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            assert_eq!(terminal.current_version.as_deref(), Some(BEFORE));
            assert_eq!(terminal.run.state, State::Unchanged);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some("The update command finished, but Synthetic CLI still reports 2.1.238.")
            );
            assert!(
                fixture
                    .calls()
                    .iter()
                    .any(|line| line.starts_with("install"))
            );
        })
        .await;
}

#[tokio::test]
async fn skips_the_installer_when_the_cli_is_already_current() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(BEFORE, "exit 42");
            let service = fixture.service();
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            assert_eq!(terminal.current_version.as_deref(), Some(BEFORE));
            assert_eq!(terminal.run.state, State::Succeeded);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some("Synthetic CLI 2.1.238 is already the latest version.")
            );
            assert!(
                !fixture
                    .calls()
                    .iter()
                    .any(|line| line.starts_with("install"))
            );
            assert_eq!(fixture.updated.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn rejects_updates_that_garcon_cannot_run() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let bundled = fixture.service_for(pathstr(&fixture.launcher), true);
            let first = status(&bundled, false).await;
            assert_eq!(first.install_method, Method::Bundled);
            assert!(!first.can_update);
            assert_eq!(first.current_version.as_deref(), Some(BEFORE));
            let manual = fixture.service();
            let status = status(&manual, false).await;
            assert_eq!(status.install_method, Method::Npm);
            assert!(!status.can_update);
            for (service, expected) in [
                (bundled, "Garcon runs its bundled Synthetic CLI".to_owned()),
                (manual, fixture.command()),
            ] {
                let error = service.start_update().await.unwrap_err();
                let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                assert_eq!(error.code, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED);
                assert!(error.message.contains(&expected));
            }
        })
        .await;
}

#[tokio::test]
async fn reports_a_missing_cli() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let missing = status(&fixture.service_for("synthetic-missing-cli", false), false).await;
            assert_eq!(missing.install_method, Method::Missing);
            assert_eq!(missing.advisory, Advisory::Unknown);
            assert!(!missing.can_update && missing.current_version.is_none());
            assert_eq!(
                missing.message.as_deref(),
                Some("Synthetic CLI (synthetic-missing-cli) was not found on PATH.")
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_the_end_of_long_installer_output_and_names_the_error_it_ends_with() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.npm(AFTER, r#"printf 'warn %.0s' $(seq 1 3000) >&2; printf '\nnpm error code EACCES\n' >&2; printf 'progress %.0s' $(seq 1 2000); exit 243"#);
        let service = fixture.service();
        service.start_update().await.unwrap();
        let terminal = settled(&service).await;
        assert_eq!(terminal.run.state, State::Failed);
        assert_eq!(terminal.run.message.as_deref(), Some("The update command exited with code 243: npm error code EACCES"));
        let output = terminal.run.output.unwrap();
        assert!(output.len() <= 10_000 && output.ends_with("npm error code EACCES"));
    }).await;
}

#[tokio::test]
async fn bounds_a_failure_message_drawn_from_one_long_output_line() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(
                AFTER,
                r#"printf 'error: %s\n' "$(printf 'x%.0s' $(seq 1 6000))" >&2; exit 1"#,
            );
            let service = fixture.service();
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            assert_eq!(terminal.run.state, State::Failed);
            assert_eq!(
                terminal
                    .run
                    .message
                    .as_ref()
                    .unwrap()
                    .encode_utf16()
                    .count(),
                500
            );
            assert!(
                parse_agent_cli_update_status(&serde_json::to_value(terminal).unwrap()).is_some()
            );
        })
        .await;
}

#[tokio::test]
async fn reads_the_binary_again_when_a_run_finishes_during_a_slow_status_read() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let initial = fixture.at("first-probe-started");
        let release = fixture.at("first-probe-release");
        script(&fixture.real, &format!(
            "v=$(cat {version}); if [ ! -f {initial} ]; then touch {initial}; for i in $(seq 1 400); do [ -f {release} ] && break; sleep 0.01; done; fi; echo \"$v\"",
            version = quoted(&fixture.version), initial = quoted(&initial), release = quoted(&release)
        ));
        fixture.npm(AFTER, &fixture.install(AFTER));
        let service = fixture.service();
        let service_for_read = service.clone();
        let read = tokio::task::spawn_local(async move { status(&service_for_read, false).await });
        timeout(Duration::from_secs(3), async {
            while !initial.exists() { sleep(Duration::from_millis(5)).await; }
        }).await.unwrap();
        service.start_update().await.unwrap();
        assert_eq!(settled(&service).await.run.state, State::Succeeded);
        fs::write(release, "release").unwrap();
        let read = read.await.unwrap();
        assert_eq!(read.run.state, State::Succeeded);
        assert_eq!(read.current_version.as_deref(), Some(AFTER));
    }).await;
}

#[tokio::test]
async fn shares_one_inspection_between_concurrent_status_reads() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let calls = fixture.at("versions.log");
            script(
                &fixture.real,
                &format!(
                    "echo probe >> {}; cat {}",
                    quoted(&calls),
                    quoted(&fixture.version)
                ),
            );
            fixture.npm(AFTER, &fixture.install(AFTER));
            let (service, release) = fixture.service_with_held_target();
            let (first, second) =
                join_held(status(&service, false), status(&service, false), release).await;
            assert_eq!(fs::read_to_string(calls).unwrap(), "probe\n");
            assert_eq!(first, second);
        })
        .await;
}

#[tokio::test]
async fn reports_an_unknown_latest_version_when_the_lookup_cannot_run() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let npm = fixture.at("tools/npm");
            write_executable(&npm, [0x7f, b'E', b'L', b'F', 0, 0, 0, 0], 0o755).unwrap();
            let first = status(&fixture.service(), false).await;
            assert_eq!(first.current_version.as_deref(), Some(BEFORE));
            assert_eq!(first.latest_version, None);
            assert_eq!(first.advisory, Advisory::Unknown);
        })
        .await;
}

#[tokio::test]
async fn reports_the_snapshot_taken_before_a_run_while_the_installer_runs() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let gate = fixture.at("release-install");
            fixture.npm(
                AFTER,
                &format!(
                    "for i in $(seq 1 400); do [ -f {} ] && break; sleep 0.01; done; {}",
                    quoted(&gate),
                    fixture.install(AFTER)
                ),
            );
            let first = fixture.service();
            let second = fixture.service();
            let start = first.start_update().await.unwrap();
            assert_eq!(start.current_version.as_deref(), Some(BEFORE));
            assert_eq!(start.advisory, Advisory::BehindLatest);
            assert_eq!(start.run.state, State::Running);
            assert_eq!(
                start.run.message,
                Some(format!("Running {}", fixture.command()))
            );
            let waiting = second.start_update().await.unwrap();
            assert_eq!(
                waiting.run.message.as_deref(),
                Some("Waiting for another update to finish"),
            );
            let snapshot = status(&first, true).await;
            assert_eq!(snapshot.current_version.as_deref(), Some(BEFORE));
            assert_eq!(snapshot.run.state, State::Running);
            fs::write(gate, "release").unwrap();
            for service in [&first, &second] {
                let run = settled(service).await.run;
                assert_eq!(run.state, State::Succeeded, "{:?}", run.message);
            }
        })
        .await;
}

// Queues a status read when the run-start log is written, the last call before the installer starts.
struct RunStartObserver {
    service: RefCell<Option<CliUpdateService>>,
    messages: Rc<RefCell<Vec<Option<String>>>>,
}

impl AgentLogger for RunStartObserver {
    fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
        let Some(service) = self.service.borrow().clone() else {
            return;
        };
        let messages = Rc::clone(&self.messages);
        tokio::task::spawn_local(async move {
            let status = service
                .status(AgentCliUpdateStatusRequest {
                    refresh: false,
                    signal: None,
                })
                .await;
            messages
                .borrow_mut()
                .push(status.ok().and_then(|status| status.run.message));
        });
    }
    fn warn(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
}

#[tokio::test]
async fn a_contended_installer_announces_its_wait_before_work_queued_at_run_start() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let gate = fixture.at("release-install");
            fixture.npm(
                AFTER,
                &format!(
                    "for i in $(seq 1 400); do [ -f {} ] && break; sleep 0.01; done; {}",
                    quoted(&gate),
                    fixture.install(AFTER)
                ),
            );
            let first = fixture.service();
            assert_eq!(
                first.start_update().await.unwrap().run.state,
                State::Running
            );
            let observer = Rc::new(RunStartObserver {
                service: RefCell::new(None),
                messages: Rc::default(),
            });
            let mut options = fixture.options_for(pathstr(&fixture.launcher), false);
            options.logger = observer.clone();
            let second = CliUpdateService::new(options);
            *observer.service.borrow_mut() = Some(second.clone());
            let waiting = second.start_update().await.unwrap();
            assert_eq!(
                observer.messages.borrow().as_slice(),
                [Some("Waiting for another update to finish".into())],
                "the installer must reach its lock wait before queued work runs"
            );
            assert_eq!(
                waiting.run.message.as_deref(),
                Some("Waiting for another update to finish")
            );
            fs::write(gate, "release").unwrap();
            assert_eq!(settled(&first).await.run.state, State::Succeeded);
            assert_eq!(settled(&second).await.run.state, State::Succeeded);
        })
        .await;
}

#[tokio::test]
async fn rust_and_bun_report_the_same_status_bytes_for_the_same_installation() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let oracle = tokio::process::Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/oracles/cli-update.ts"
                ))
                .arg(fixture.root.path())
                .output()
                .await
                .unwrap();
            assert!(
                oracle.status.success(),
                "{}",
                String::from_utf8_lossy(&oracle.stderr)
            );
            fs::write(&fixture.version, format!("{BEFORE} (Synthetic CLI)\n")).unwrap();
            let service = fixture.service();
            let before = status(&service, false).await;
            service.start_update().await.unwrap();
            let after = settled(&service).await;
            assert_eq!(after.run.state, State::Succeeded);
            #[derive(serde::Serialize)]
            struct Transition {
                before: AgentCliUpdateStatus,
                after: AgentCliUpdateStatus,
            }
            let actual = serde_json::to_string(&Transition { before, after }).unwrap();
            assert_eq!(actual, String::from_utf8(oracle.stdout).unwrap());
        })
        .await;
}

#[tokio::test]
async fn reports_an_installer_that_cannot_be_started_as_the_original_reports_it() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let oracle = tokio::process::Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/oracles/cli-update-launch-failure.ts"
                ))
                .arg(fixture.root.path())
                .output()
                .await
                .unwrap();
            assert!(
                oracle.status.success(),
                "{}",
                String::from_utf8_lossy(&oracle.stderr)
            );
            // The oracle's own run leaves its log and its marker behind.
            fs::remove_file(fixture.at("npm.log")).unwrap();
            fs::remove_file(fixture.at("vanish")).unwrap();

            fixture.vanishing_npm();
            let service = fixture.service();
            status(&service, false).await;
            fs::write(fixture.at("vanish"), "").unwrap();
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            let original: Value = garcon_js::json::from_slice(&oracle.stdout).unwrap();
            assert_eq!(serde_json::to_value(&terminal.run).unwrap(), original);
            assert_eq!(terminal.run.state, State::Failed);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some(
                    format!(
                        "ENOENT: no such file or directory, posix_spawn '{}'",
                        fixture.at("tools/npm").display()
                    )
                    .as_str()
                )
            );
        })
        .await;
}

fn status_request() -> AgentCliUpdateStatusRequest {
    AgentCliUpdateStatusRequest {
        refresh: false,
        signal: None,
    }
}

fn contained(result: ExecutorResult<AgentCliUpdateStatus>, site: &str) -> String {
    let message = result.unwrap_err().to_string();
    assert!(
        message.starts_with(&format!("{site} panicked: test fault at")),
        "{message}"
    );
    message
}

#[tokio::test]
async fn a_panicking_inspection_fails_every_sharing_reader_and_the_next_status_inspects_again() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let (service, release) = fixture.service_with_held_target();
            let fault = test_fault::arm_once("cli_update.inspect");
            let (first, second) = join_held(
                service.status(status_request()),
                service.status(status_request()),
                release,
            )
            .await;
            drop(fault);
            let first = contained(first, "cli_update.inspect");
            assert_eq!(contained(second, "cli_update.inspect"), first);
            let recovered = status(&service, false).await;
            assert_eq!(recovered.current_version.as_deref(), Some(BEFORE));
            assert_eq!(recovered.run.state, State::Idle);
        })
        .await;
}

#[tokio::test]
async fn a_panicking_start_fails_every_concurrent_request_and_the_next_update_starts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let (service, release) = fixture.service_with_held_target();
            let fault = test_fault::arm_once("cli_update.begin");
            let (first, second) =
                join_held(service.start_update(), service.start_update(), release).await;
            drop(fault);
            let first = contained(first, "cli_update.begin");
            assert_eq!(contained(second, "cli_update.begin"), first);
            assert_eq!(status(&service, false).await.run.state, State::Idle);
            let started = service.start_update().await.unwrap();
            assert_eq!(started.run.state, State::Running);
            assert_eq!(settled(&service).await.run.state, State::Succeeded);
        })
        .await;
}

#[tokio::test]
async fn a_start_that_panics_after_the_run_began_fails_the_run_and_the_next_update_starts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let service = fixture.service();
            let fault = test_fault::arm_once("cli_update.started");
            let failed = service.start_update().await;
            drop(fault);
            contained(failed, "cli_update.begin");
            let stopped = status(&service, false).await;
            assert_eq!(stopped.run.state, State::Failed);
            assert_eq!(
                stopped.run.message.as_deref(),
                Some("The update stopped before it finished.")
            );
            assert_eq!(stopped.run.finished_at.as_deref(), Some(TIMESTAMP));
            let started = service.start_update().await.unwrap();
            assert_eq!(started.run.state, State::Running);
            assert_eq!(settled(&service).await.run.state, State::Succeeded);
        })
        .await;
}

#[tokio::test]
async fn a_panicking_run_finishes_failed_and_the_next_update_starts() {
    const NEWER: &str = "2.1.301";
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let service = fixture.service();
            let fault = test_fault::arm_once("cli_update.execute");
            let started = service.start_update().await.unwrap();
            assert_eq!(started.run.state, State::Running);
            let failed = settled(&service).await;
            drop(fault);
            assert_eq!(failed.run.state, State::Failed);
            assert_eq!(
                failed.run.message.as_deref(),
                Some("cli_update.execute panicked: test fault at cli_update.execute")
            );
            assert_eq!(failed.run.output, None);
            assert_eq!(failed.run.finished_at.as_deref(), Some(TIMESTAMP));
            fixture.npm(NEWER, &fixture.install(NEWER));
            let restarted = service.start_update().await.unwrap();
            assert_eq!(restarted.run.state, State::Running);
            let updated = settled(&service).await;
            assert_eq!(updated.run.state, State::Succeeded);
            assert_eq!(updated.current_version.as_deref(), Some(NEWER));
        })
        .await;
}

/// A logger that panics the first time it logs `CLI update finished.`.
#[derive(Default)]
struct PanicsOnFinished {
    panicked: Cell<bool>,
}

impl PanicsOnFinished {
    fn log(&self, message: &str) {
        if message == "CLI update finished." && !self.panicked.replace(true) {
            panic!("synthetic logger failure");
        }
    }
}

impl AgentLogger for PanicsOnFinished {
    fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
        self.log(message);
    }
    fn warn(&self, message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
        self.log(message);
    }
    fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
}

fn service_logging_to(fixture: &Fixture, logger: Rc<PanicsOnFinished>) -> CliUpdateService {
    let mut options = fixture.options_for(pathstr(&fixture.launcher), false);
    options.logger = logger;
    CliUpdateService::new(options)
}

async fn assert_next_update_installs(fixture: &Fixture, service: &CliUpdateService) {
    const NEWER: &str = "2.1.302";
    fixture.npm(NEWER, &fixture.install(NEWER));
    let restarted = service.start_update().await.unwrap();
    assert_eq!(restarted.run.state, State::Running);
    let updated = settled(service).await;
    assert_eq!(updated.run.state, State::Succeeded);
    assert_eq!(updated.current_version.as_deref(), Some(NEWER));
}

#[tokio::test]
async fn a_logger_that_panics_after_a_run_settles_keeps_its_outcome_and_the_next_update_starts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &fixture.install(AFTER));
            let logger = Rc::new(PanicsOnFinished::default());
            let service = service_logging_to(&fixture, logger.clone());
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            assert!(logger.panicked.get());
            assert_eq!(terminal.run.state, State::Succeeded);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some(
                    "Updated Synthetic CLI to 2.1.300. Running chats keep the previous version; new sessions use the update."
                )
            );
            assert_next_update_installs(&fixture, &service).await;
        })
        .await;
}

#[tokio::test]
async fn a_logger_that_panics_on_a_failed_run_keeps_the_real_failure() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(
                AFTER,
                "echo 'npm error synthetic install failure' >&2; exit 3",
            );
            let logger = Rc::new(PanicsOnFinished::default());
            let service = service_logging_to(&fixture, logger.clone());
            service.start_update().await.unwrap();
            let terminal = settled(&service).await;
            assert!(logger.panicked.get());
            assert_eq!(terminal.run.state, State::Failed);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some("The update command exited with code 3: npm error synthetic install failure")
            );
            assert_next_update_installs(&fixture, &service).await;
        })
        .await;
}

#[tokio::test]
async fn a_logger_that_panics_when_the_cli_is_already_current_keeps_the_succeeded_run() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(BEFORE, "exit 42");
            let logger = Rc::new(PanicsOnFinished::default());
            let service = service_logging_to(&fixture, logger.clone());
            assert_eq!(
                service.start_update().await.unwrap_err().to_string(),
                "cli_update.begin panicked: synthetic logger failure"
            );
            assert!(logger.panicked.get());
            let terminal = status(&service, false).await;
            assert_eq!(terminal.run.state, State::Succeeded);
            assert_eq!(
                terminal.run.message.as_deref(),
                Some("Synthetic CLI 2.1.238 is already the latest version.")
            );
            assert_next_update_installs(&fixture, &service).await;
        })
        .await;
}

#[tokio::test]
async fn an_invalid_clock_when_the_run_finishes_fails_the_run_and_the_next_update_starts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.npm(AFTER, &format!("sleep 0.2; {}", fixture.install(AFTER)));
            let now = garcon_js::date_parse::date_parse(TIMESTAMP).unwrap();
            let clock = Rc::new(ManualClock::new(now));
            let mut options = fixture.options_for(pathstr(&fixture.launcher), false);
            options.clock = Some(clock.clone());
            let service = CliUpdateService::new(options);
            assert_eq!(
                service.start_update().await.unwrap().run.state,
                State::Running
            );
            clock.set(i64::MAX);
            // The run snapshot answers status without the clock until the run
            // settles; then the inspection's own timestamp fails.
            timeout(Duration::from_secs(10), async {
                while service
                    .status(status_request())
                    .await
                    .is_ok_and(|status| status.run.state == State::Running)
                {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            clock.set(now);
            let stopped = status(&service, false).await;
            assert_eq!(stopped.run.state, State::Failed);
            assert_eq!(
                stopped.run.message.as_deref(),
                Some("The update stopped before it finished.")
            );
            assert_eq!(stopped.run.finished_at, None);
            assert_next_update_installs(&fixture, &service).await;
        })
        .await;
}
