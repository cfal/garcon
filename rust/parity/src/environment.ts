import { chmod, copyFile, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { parseChatId } from '../../../common/chat-id.js';
import { Deferred, withTimeout } from '../../../integration-tests/support/deferred.js';
import { FakeChatCompletionsModel, chatCompletionsText, type HeldChatCompletionsTurn } from '../../../integration-tests/support/fake-chat-completions-model.js';
import { fixtureAuthToken, prepareFixtureAuth } from '../../../integration-tests/support/fixture-auth.js';
import { frontDoorEnvironment, isolatedEnvironment, pumpLines } from '../../../integration-tests/support/garcon-process.js';
import { runFixtureGit, runFixtureGitAt } from '../../../integration-tests/support/git-fixture.js';
import { seedClaudeDrift, seedReplayPages } from './ledger-fixture.js';

const READY_PATTERN = /Started at (http:\/\/[^\s]+)/;
const STARTUP_TIMEOUT_MS = 60_000;
// A fixed web build keeps static-asset recordings independent of local builds.
const WEB_BUILD_FIXTURE = 'rust/parity/fixtures/web-build';
// Shell discovery and project Git commands need these; all other tools are
// intentionally absent from the server's PATH.
const SERVER_TOOLS = ['sh', 'bash', 'git'];
const AGENT_CLI_TOOLS = ['codex', 'opencode', 'pi', 'amp', 'droid', 'agy', 'cursor-agent'];
const SYSTEM_PATH = '/usr/bin:/bin';
const FIXTURE_COMMIT_DATE = '2026-01-03T12:00:00Z';
export const PROJECT_FIXTURES = ['git', 'gh', 'git-empty', 'git-remote'] as const;
export type ProjectFixture = typeof PROJECT_FIXTURES[number];
export const MODEL_FIXTURES = ['openai-sse', 'openai-sse-git', 'openai-sse-ledger', 'openai-sse-terminal-order'] as const;
export type ModelFixture = typeof MODEL_FIXTURES[number];

export interface ParityDirectories {
  root: string;
  configDir: string;
  workspaceDir: string;
  projectDir: string;
  homeDir: string;
}

export interface ParityCredentials {
  username: string;
  password: string;
}

export interface ServerBuild {
  label: string;
  command: string[];
  // How long to let the controller's deferred writes land before it is
  // stopped after a scenario. The chat registry saves up to a second after
  // its last change; waiting that long shows whether the save came without a
  // shutdown to flush it.
  settleMs?: number;
}

const DEFERRED_WRITE_SETTLE_MS = 1_200;

export interface StartedServer {
  origin: string;
  baseUrl: string;
  port: string;
  token: string;
  credentials: ParityCredentials;
  dirs: ParityDirectories;
  fallbackLogPath: string;
  // The spawned process; behind the front door the original is its child.
  pid: number;
  // From spawn until the server announced its URL.
  startupMs: number;
  // CPU and peak RSS of the reaped process, available after shutdown.
  resourceUsage?(): ReturnType<Bun.Subprocess['resourceUsage']>;
  waitForModelRequest?(): Promise<void>;
  releaseModelResponse?(): void;
  // `[value, placeholder]`: values the harness made for this start, which a
  // recording shows under the placeholder wherever the server keeps them.
  fixture: ReadonlyArray<readonly [string, string]>;
  logs(): string;
  // Stops the process and waits for its exit, forcing it after ten seconds
  // when it ignores the signal. Resolves to whether it stopped on its own.
  shutdown(): Promise<boolean>;
  // Stops the model fixture and removes the directories. The process must
  // have stopped first.
  dispose(): Promise<void>;
  stop(): Promise<void>;
  // Stops the server and starts it again on the same directories, with the
  // session the first start took: the original keeps its sessions on disk.
  restart(): Promise<StartedServer>;
}

export interface ServerOptions {
  basePath?: string;
  files?: Record<string, string>;
  transcriptViews?: Record<string, string>;
  transcriptFixture?: 'claude-drift' | 'replay-pages';
  projectFixture?: ProjectFixture;
  terminalFixture?: 'quiet-shell';
  agentCliFixture?: 'fail-start';
  modelFixture?: ModelFixture;
  // Defaults to the fixture build; benchmarks serve a real production build.
  webBuildDir?: string;
  prepare?(dirs: ParityDirectories): Promise<void>;
  onReady?(pid: number): void;
  // Extra environment for this server, such as a unit kill switch.
  environment?: Record<string, string>;
  // `none` starts without a provisioned account, for registration and the
  // setup-required states. No session token is taken, and a request that asks
  // for one is sent without it.
  account?: 'provisioned' | 'none';
  // `disabled` starts the server with authentication disabled, for a user
  // behind their own authentication. Every request is accepted without a
  // token, and the routes that register, sign in, or change credentials refuse.
  auth?: 'enabled' | 'disabled';
}

// The original is the TypeScript controller, started exactly as `bun run
// start` does. Every build under test receives the same arguments.
export function originalBuild(): ServerBuild {
  return { label: 'original', command: [process.execPath, 'server/main.ts'], settleMs: DEFERRED_WRITE_SETTLE_MS };
}

export function commandBuild(command: string): ServerBuild {
  return { label: command, command: command.split(/\s+/).filter(Boolean), settleMs: DEFERRED_WRITE_SETTLE_MS };
}

// The modes the original gives its own files and directories, so that a
// seeded file passes the checks the original makes of the ones it wrote:
// it refuses to start while a credential file is readable by another account.
const PRIVATE_FILE = 0o600;
const PRIVATE_DIRECTORY = 0o700;
const PROJECT_FILE = 0o664;
const PROJECT_DIRECTORY = 0o775;

async function createDirectories(): Promise<ParityDirectories> {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'garcon-parity-')));
  const dirs = {
    root,
    configDir: join(root, 'config'),
    workspaceDir: join(root, 'workspace'),
    projectDir: join(root, 'project'),
    homeDir: join(root, 'home'),
  };
  await Promise.all([
    mkdir(dirs.configDir, { recursive: true, mode: PRIVATE_DIRECTORY }),
    mkdir(dirs.workspaceDir, { recursive: true, mode: PRIVATE_DIRECTORY }),
    mkdir(dirs.projectDir, { recursive: true }),
    mkdir(join(dirs.homeDir, 'tmp'), { recursive: true }),
  ]);
  return dirs;
}

async function createToolPath(root: string): Promise<string> {
  const path = join(root, 'bin');
  await mkdir(path, { mode: PRIVATE_DIRECTORY });
  for (const tool of SERVER_TOOLS) {
    const executable = Bun.which(tool, { PATH: SYSTEM_PATH });
    if (!executable) throw new Error(`Parity scenarios require ${tool} on ${SYSTEM_PATH}`);
    await symlink(executable, join(path, tool));
  }
  return path;
}

// A seed under config/ or workspace/ stands in for a file the original
// wrote, so it gets that file's modes. Project tree recordings compare the
// seeded permissions, which must not depend on the replay host's umask.
async function seedFiles(dirs: ParityDirectories, files: Record<string, string>): Promise<void> {
  for (const [relativePath, contents] of Object.entries(files)) {
    const [root, ...rest] = relativePath.split('/');
    const base = root === 'project' ? dirs.projectDir
      : root === 'workspace' ? dirs.workspaceDir
        : root === 'config' ? dirs.configDir
          : null;
    if (!base || rest.length === 0) throw new Error(`Seed path must start with project/, workspace/, or config/: ${relativePath}`);
    const target = join(base, ...rest);
    if (root === 'project') {
      let parent = base;
      for (const directory of rest.slice(0, -1)) {
        parent = join(parent, directory);
        await mkdir(parent, { recursive: true });
        await chmod(parent, PROJECT_DIRECTORY);
      }
      await writeFile(target, contents, { mode: PROJECT_FILE });
      await chmod(target, PROJECT_FILE);
    } else {
      await mkdir(dirname(target), { recursive: true, mode: PRIVATE_DIRECTORY });
      await writeFile(target, contents, { mode: PRIVATE_FILE });
    }
  }
}

// Seeds empty current views through the original store so artifacts can
// compare token estimates derived from the same view ID in every run.
async function seedTranscriptViews(dirs: ParityDirectories, views: Record<string, string>): Promise<void> {
  const { TranscriptLedgerStore } = await import('../../../server/controller/ledger/store.js');
  const { transcriptViewId } = await import('../../../server/controller/ledger/contracts.js');
  const store = new TranscriptLedgerStore(join(dirs.workspaceDir, 'transcript-ledgers'), {
    now: () => '2026-01-03T12:00:00.000Z',
  });
  try {
    for (const [chatId, viewId] of Object.entries(views)) {
      store.initializeCurrentView(parseChatId(chatId), { viewId: transcriptViewId(viewId), contentStartOrdinal: 1 });
    }
  } finally {
    store.close();
  }
}

async function seedProjectFixture(repoRoot: string, dirs: ParityDirectories, bin: string, fixture: ProjectFixture): Promise<void> {
  const project = dirs.projectDir;
  await runFixtureGit(project, 'init', '-b', 'main', '--template=', '--object-format=sha1');
  await runFixtureGit(project, 'config', 'user.name', 'Parity Fixture');
  await runFixtureGit(project, 'config', 'user.email', 'parity@example.invalid');
  if (fixture === 'git-empty') return;
  await writeFile(join(project, 'example.txt'), 'initial\n');
  await runFixtureGit(project, 'add', '--', 'example.txt');
  await runFixtureGitAt(project, FIXTURE_COMMIT_DATE, 'commit', '-m', 'Initial synthetic commit');
  await runFixtureGit(project, 'branch', 'fixture-base');
  await writeFile(join(project, 'example.txt'), 'initial\nchanged\n');
  if (fixture === 'gh') {
    await runFixtureGit(project, 'remote', 'add', 'origin', 'https://git.example.invalid/parity/repository.git');
    await writeFile(join(project, 'gh-fixture.json'), JSON.stringify({ label: 'parity' }));
    await copyFile(join(repoRoot, 'server/remote/__tests__/fixtures/fake-gh.js'), join(bin, 'gh'));
    await chmod(join(bin, 'gh'), 0o700);
    await symlink(process.execPath, join(bin, 'bun'));
  }
  if (fixture === 'git-remote') await seedRemoteFixture(dirs);
}

async function seedRemoteFixture({ root, projectDir: project }: ParityDirectories): Promise<void> {
  const remote = join(root, 'remote.git');
  const clone = join(root, 'remote-work');
  const base = (await runFixtureGit(project, 'rev-parse', 'HEAD')).trim();
  const remoteCommitDate = '2026-01-04T12:00:00Z';

  await mkdir(remote);
  await runFixtureGit(remote, 'init', '--bare', '-b', 'main', '--template=', '--object-format=sha1');
  await runFixtureGit(project, 'remote', 'add', 'origin', remote);
  // Otherwise Git 2.48+ can add an origin/HEAD decoration on fetch.
  await runFixtureGit(project, 'config', 'remote.origin.followRemoteHEAD', 'never');
  await runFixtureGit(project, 'config', 'pull.rebase', 'false');
  await runFixtureGit(project, 'push', '--set-upstream', 'origin', 'main');
  await runFixtureGit(root, 'clone', '--no-hardlinks', remote, clone);
  await runFixtureGit(clone, 'config', 'user.name', 'Parity Fixture');
  await runFixtureGit(clone, 'config', 'user.email', 'parity@example.invalid');

  await writeFile(join(clone, 'remote.txt'), 'from the remote\n');
  await runFixtureGit(clone, 'add', '--', 'remote.txt');
  await runFixtureGitAt(clone, remoteCommitDate, 'commit', '-m', 'Remote synthetic commit');
  await runFixtureGit(clone, 'push', '--quiet', 'origin', 'main');

  await runFixtureGit(clone, 'checkout', '--quiet', '-b', 'diverged', base);
  await writeFile(join(clone, 'example.txt'), 'initial\nremote\n');
  await runFixtureGitAt(clone, remoteCommitDate, 'commit', '-am', 'Diverged synthetic commit');
  await runFixtureGit(clone, 'push', '--quiet', 'origin', 'diverged');
  await rm(clone, { recursive: true, force: true });
  await runFixtureGit(project, 'branch', 'diverged-local', base);
  await runFixtureGit(project, 'config', 'branch.diverged-local.remote', 'origin');
  await runFixtureGit(project, 'config', 'branch.diverged-local.merge', 'refs/heads/diverged');
}

async function seedModelFixture(dirs: ParityDirectories, model: FakeChatCompletionsModel,
  fixture: ModelFixture): Promise<HeldChatCompletionsTurn[]> {
  const git = fixture === 'openai-sse-git';
  const turns = git ? [] : [model.scriptHeldTurn([chatCompletionsText('Synthetic assistant reply', {
    usage: { prompt_tokens: 4, completion_tokens: 3, total_tokens: 7 },
  })])];
  if (git) {
    model.scriptTurn([chatCompletionsText('Proposed message:\n```\n# fix(repo): record the staged change\n\nSynthetic detail.\n```')]);
    model.scriptTurn([chatCompletionsText('"Fixture-Branch".')]);
  }
  if (fixture === 'openai-sse-ledger') {
    for (const reply of ['Successor reply', 'Default selection reply', 'Empty selection reply', 'Continuation reply']) {
      turns.push(model.scriptHeldTurn([chatCompletionsText(reply)]));
    }
  }
  if (fixture === 'openai-sse-terminal-order') {
    turns.push(model.scriptHeldTurn([chatCompletionsText('Synthetic resumed reply')]));
    model.scriptFault({ kind: 'http-error', status: 400, code: 'invalid_request_error', message: 'Synthetic model refusal.' });
  }
  const provider = 'parity_openai';
  const endpoint = 'parity_openai_endpoint';
  const at = '2026-01-03T12:00:00.000Z';
  const generation = {
    executorId: 'local', agentId: 'direct-openai-compatible', model: 'synthetic',
    apiProviderId: provider, modelEndpointId: endpoint, modelProtocol: 'openai-compatible',
    thinkingMode: 'none',
  };
  await seedFiles(dirs, {
    'config/api-providers.json': JSON.stringify({
      version: 2, legacyProviderIds: [],
      apiProviders: [{
        id: provider, revision: 1, label: 'Parity Fixture', createdAt: at, updatedAt: at,
        endpoints: [{
          id: endpoint, protocol: 'openai-compatible', baseUrl: `${model.baseUrl}/v1`,
          apiKey: '', defaultModel: 'synthetic', models: [{ value: 'synthetic', label: 'Synthetic' }],
          capabilities: { chatCompletions: true, responses: false },
        }],
      }],
    }),
    'workspace/api-provider-assignments.json': JSON.stringify({
      version: 1, revision: 1, assignments: { local: [provider] },
    }),
    ...(git ? {
      'workspace/project-settings.json': JSON.stringify({
        features: { transcriptSearch: { enabled: false } },
        ui: { chatTitle: generation, commitMessage: { ...generation, useCommonDirPrefix: true } },
      }),
    } : { 'workspace/chats.json': JSON.stringify({
      version: 6, sessions: {
        '1000000000000001': {
          agentId: 'direct-openai-compatible', agentOwnershipEpoch: 'fixture-epoch',
          agentSettingsById: {
            'direct-openai-compatible': { ownerId: 'direct-openai-compatible', schemaVersion: 1, values: {} },
          },
          projectPath: dirs.projectDir, model: 'synthetic',
          apiProviderId: provider, modelEndpointId: endpoint, modelProtocol: 'openai-compatible',
          permissionMode: 'default', thinkingMode: 'none', carryOverSegments: [],
          nativeSeedReceipt: null, carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
        },
      },
    }) }),
  });
  return turns;
}

// The secrets the fixture account was written with. The server signs its
// sessions with one and checks passwords against the other, so each must
// survive every rewrite of the file unless a route replaces it.
async function fixtureSecrets(configDir: string): Promise<Array<readonly [string, string]>> {
  const stored = JSON.parse(await readFile(join(configDir, 'auth.json'), 'utf8')) as Record<string, unknown>;
  return ['passwordHash', 'jwtSecret']
    .filter((key) => typeof stored[key] === 'string')
    .map((key): readonly [string, string] => [stored[key] as string, `{{${key}}}`]);
}

export async function startServer(repoRoot: string, build: ServerBuild, options: ServerOptions = {}): Promise<StartedServer> {
  const dirs = await createDirectories();
  const unprovisioned = options.account === 'none';
  let model: FakeChatCompletionsModel | undefined;
  let heldTurns: HeldChatCompletionsTurn[] = [];
  const { path, credentials, fallbackLogPath, fixture } = await (async () => {
    const path = await createToolPath(dirs.root);
    if (options.agentCliFixture === 'fail-start') {
      const failure = join(path, 'fail-agent-start');
      await copyFile(join(repoRoot, 'rust/parity/fixtures/fail-agent-start.sh'), failure);
      await chmod(failure, 0o700);
      await Promise.all(AGENT_CLI_TOOLS.map((tool) => symlink(failure, join(path, tool))));
    }
    // A fixed username keeps recorded responses that echo it comparable.
    const credentials = unprovisioned
      ? { username: 'parity', password: '' }
      : await prepareFixtureAuth(dirs.configDir, 'parity');
    const fixture: Array<readonly [string, string]> = unprovisioned ? [] : await fixtureSecrets(dirs.configDir);
    if (options.projectFixture) await seedProjectFixture(repoRoot, dirs, path, options.projectFixture);
    if (options.terminalFixture === 'quiet-shell') {
      await copyFile(join(repoRoot, 'rust/parity/fixtures/quiet-terminal.sh'), join(path, 'quiet-terminal'));
      await chmod(join(path, 'quiet-terminal'), 0o700);
    }
    await seedFiles(dirs, options.files ?? {});
    if (options.transcriptViews) await seedTranscriptViews(dirs, options.transcriptViews);
    if (options.transcriptFixture === 'claude-drift') await seedClaudeDrift(dirs);
    if (options.transcriptFixture === 'replay-pages') await seedReplayPages(dirs);
    await options.prepare?.(dirs);
    if (options.modelFixture) {
      model = FakeChatCompletionsModel.start();
      heldTurns = await seedModelFixture(dirs, model, options.modelFixture);
    }
    const fallbackLogPath = join(dirs.root, 'fallback.log');
    await writeFile(fallbackLogPath, '');
    // The loopback model the provider points at listens on a port of its own.
    if (model) fixture.push([model.baseUrl, '{{modelOrigin}}']);
    return { path, credentials, fallbackLogPath, fixture };
  })().catch(async (error: unknown) => {
    model?.stop();
    await rm(dirs.root, { recursive: true, force: true });
    throw error;
  });

  const args = [
    '--port', '0',
    '--bind-address', '127.0.0.1',
    '--config-dir', dirs.configDir,
    '--workspace-dir', dirs.workspaceDir,
    '--project-base-dir', dirs.projectDir,
    ...(options.basePath ? ['--base-path', options.basePath] : []),
    ...(options.auth === 'disabled' ? ['--disable-auth'] : []),
  ];
  let output = '';
  const dispose = async () => {
    model?.stop();
    await rm(dirs.root, { recursive: true, force: true });
  };

  // Starts a process and waits for its URL. The first start takes a session
  // token; a restart keeps the one it took, which must outlive the process.
  const launch = async (session: string | null): Promise<StartedServer> => {
    const spawnedAt = performance.now();
    // A fixed umask keeps the mode of a file the server writes with default
    // permissions the same on every machine.
    const umask = process.umask(0o022);
    const child = Bun.spawn({
      cmd: [...build.command, ...args],
      cwd: repoRoot,
      // A fixed time zone and locale keep recordings comparable across machines.
      env: isolatedEnvironment(dirs.homeDir, {
        TZ: 'UTC',
        LANG: 'C.UTF-8',
        ...frontDoorEnvironment(),
        GARCON_RS_FALLBACK_LOG: fallbackLogPath,
        GARCON_WEB_BUILD_DIR: options.webBuildDir ?? join(repoRoot, WEB_BUILD_FIXTURE),
        ...options.environment,
        PATH: path,
        ...(options.terminalFixture === 'quiet-shell' ? { GARCON_TERMINAL_SHELL: join(path, 'quiet-terminal') } : {}),
        ...(options.projectFixture ? {
          GIT_CONFIG_NOSYSTEM: '1',
          GIT_AUTHOR_DATE: FIXTURE_COMMIT_DATE,
          GIT_COMMITTER_DATE: FIXTURE_COMMIT_DATE,
        } : {}),
      }),
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'pipe',
    });
    process.umask(umask);

    const ready = new Deferred<string>();
    const onLine = (line: string) => {
      const match = READY_PATTERN.exec(line);
      if (match) ready.resolve(match[1].replace(/\/$/, ''));
    };
    const onText = (text: string) => { output += text; };
    void pumpLines(child.stdout, 'stdout', onText, onLine);
    void pumpLines(child.stderr, 'stderr', onText, onLine);
    void child.exited.then((code) => ready.reject(new Error(`${build.label} exited with code ${code} before it was ready\n${output}`)));

    let stopping: Promise<boolean> | undefined;
    const shutdown = (): Promise<boolean> => stopping ??= (async () => {
      child.kill('SIGTERM');
      const exited = await Promise.race([child.exited.then(() => true), Bun.sleep(10_000).then(() => false)]);
      if (!exited) child.kill('SIGKILL');
      await child.exited;
      return exited;
    })();
    try {
      const baseUrl = await withTimeout(ready.promise, STARTUP_TIMEOUT_MS,
        () => `${build.label} did not start within ${STARTUP_TIMEOUT_MS} ms\n${output}`);
      const startupMs = performance.now() - spawnedAt;
      options.onReady?.(child.pid);
      const url = new URL(baseUrl);
      const started: StartedServer = {
        origin: url.origin,
        baseUrl,
        port: url.port,
        // A server without an account has no session to log into, and with
        // authentication disabled the login route refuses: neither needs a token.
        token: session === null
          ? (unprovisioned || options.auth === 'disabled' ? '' : await fixtureAuthToken(baseUrl, credentials))
          : session,
        credentials,
        dirs,
        fallbackLogPath,
        fixture,
        pid: child.pid,
        startupMs,
        resourceUsage: () => child.resourceUsage(),
        logs: () => output,
        shutdown,
        dispose,
        stop: async () => {
          await shutdown();
          await dispose();
        },
        restart: async () => {
          await shutdown();
          return launch(started.token);
        },
        ...(heldTurns.length > 0 ? {
          waitForModelRequest: async () => {
            const turn = heldTurns[0];
            if (!turn) throw new Error('No held model turn remains');
            await withTimeout(turn.requested, 10_000, () => 'The held model turn did not receive a request');
          },
          releaseModelResponse: () => heldTurns.shift()?.release(),
        } : {}),
      };
      return started;
    } catch (error) {
      await shutdown();
      throw error;
    }
  };

  try {
    return await launch(null);
  } catch (error) {
    await dispose();
    throw error;
  }
}
