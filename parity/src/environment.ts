import { chmod, copyFile, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { Deferred, withTimeout } from '../../integration-tests/support/deferred.js';
import { FakeChatCompletionsModel, chatCompletionsText, type HeldChatCompletionsTurn } from '../../integration-tests/support/fake-chat-completions-model.js';
import { fixtureAuthToken, prepareFixtureAuth } from '../../integration-tests/support/fixture-auth.js';
import { isolatedEnvironment, pumpLines } from '../../integration-tests/support/garcon-process.js';
import { runFixtureGit, runFixtureGitAt } from '../../integration-tests/support/git-fixture.js';
import { seedClaudeDrift, seedReplayPages, seedScriptPairs, seedTranscriptViews } from './ledger-fixture.js';

const READY_PATTERN = /Started at (http:\/\/[^\s]+)/;
const STARTUP_TIMEOUT_MS = 60_000;
const WEB_BUILD_FIXTURE = 'parity/fixtures/web-build';
const SERVER_TOOLS = ['sh', 'bash', 'git'];
const AGENT_CLI_TOOLS = ['codex', 'opencode', 'pi', 'amp', 'droid', 'agy', 'cursor-agent'];
const SYSTEM_PATH = '/usr/bin:/bin';
const FIXTURE_COMMIT_DATE = '2026-01-03T12:00:00Z';
const FIXTURE_GIT_CLOCK = '2026-12-03T12:00:00Z';
export const FIXTURE_GIT_ENV = {
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_AUTHOR_DATE: FIXTURE_COMMIT_DATE,
  GIT_COMMITTER_DATE: FIXTURE_COMMIT_DATE,
  GIT_TEST_DATE_NOW: String(Date.parse(FIXTURE_GIT_CLOCK) / 1000),
};
export const PROJECT_FIXTURES = ['git', 'gh', 'git-empty', 'git-remote'] as const;
export type ProjectFixture = typeof PROJECT_FIXTURES[number];
export const MODEL_FIXTURES = ['openai-sse', 'openai-sse-git', 'openai-sse-ledger', 'openai-sse-terminal-order'] as const;
export type ModelFixture = typeof MODEL_FIXTURES[number];
export const WORKFLOW_LIVE_FIXTURES = ['automatic'] as const;
export type WorkflowLiveFixture = typeof WORKFLOW_LIVE_FIXTURES[number];
const WORKFLOW_LIVE_ENVIRONMENT: Record<WorkflowLiveFixture, Record<string, string>> = {
  automatic: { GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1' },
};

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
  pid: number;
  startupMs: number;
  waitForModelRequest?(): Promise<void>;
  releaseModelResponse?(): void;
  fixture: ReadonlyArray<readonly [string, string]>;
  logs(): string;
  shutdown(): Promise<boolean>;
  dispose(): Promise<void>;
  stop(): Promise<void>;
  restart(): Promise<StartedServer>;
}

export interface ServerOptions {
  basePath?: string;
  files?: Record<string, string>;
  transcriptViews?: Record<string, string>;
  transcriptFixture?: 'claude-drift' | 'replay-pages' | 'script-pairs';
  projectFixture?: ProjectFixture;
  terminalFixture?: 'quiet-shell';
  agentCliFixture?: 'fail-start';
  modelFixture?: ModelFixture;
  webBuildFile?: string;
  prepare?(dirs: ParityDirectories): Promise<void>;
  onReady?(pid: number): void;
  environment?: Record<string, string>;
  workflowLive?: WorkflowLiveFixture;
  account?: 'provisioned' | 'none';
  auth?: 'enabled' | 'disabled';
}

export function commandBuild(command: string): ServerBuild {
  const args = command.trim().split(/\s+/).filter(Boolean);
  if (args.length === 0) throw new Error('--build requires a native controller command');
  return { label: 'native', command: args, settleMs: DEFERRED_WRITE_SETTLE_MS };
}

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
    await copyFile(join(repoRoot, 'crates/garcon-runtime/tests/fixtures/fake-gh.js'), join(bin, 'gh'));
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
  const { path, credentials, fixture } = await (async () => {
    const path = await createToolPath(dirs.root);
    if (options.agentCliFixture === 'fail-start') {
      const failure = join(path, 'fail-agent-start');
      await copyFile(join(repoRoot, 'parity/fixtures/fail-agent-start.sh'), failure);
      await chmod(failure, 0o700);
      await Promise.all(AGENT_CLI_TOOLS.map((tool) => symlink(failure, join(path, tool))));
    }
    const credentials = unprovisioned
      ? { username: 'parity', password: '' }
      : await prepareFixtureAuth(dirs.configDir, 'parity');
    const fixture: Array<readonly [string, string]> = unprovisioned ? [] : await fixtureSecrets(dirs.configDir);
    if (options.projectFixture) await seedProjectFixture(repoRoot, dirs, path, options.projectFixture);
    if (options.terminalFixture === 'quiet-shell') {
      await copyFile(join(repoRoot, 'parity/fixtures/quiet-terminal.sh'), join(path, 'quiet-terminal'));
      await chmod(join(path, 'quiet-terminal'), 0o700);
    }
    await seedFiles(dirs, options.files ?? {});
    if (options.transcriptViews) await seedTranscriptViews(dirs, options.transcriptViews);
    if (options.transcriptFixture === 'claude-drift') await seedClaudeDrift(dirs);
    if (options.transcriptFixture === 'replay-pages') await seedReplayPages(dirs);
    if (options.transcriptFixture === 'script-pairs') await seedScriptPairs(dirs);
    await options.prepare?.(dirs);
    if (options.modelFixture) {
      model = FakeChatCompletionsModel.start();
      heldTurns = await seedModelFixture(dirs, model, options.modelFixture);
    }
    if (model) fixture.push([model.baseUrl, '{{modelOrigin}}']);
    return { path, credentials, fixture };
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

  const launch = async (session: string | null): Promise<StartedServer> => {
    const spawnedAt = performance.now();
    const umask = process.umask(0o022);
    const child = Bun.spawn({
      cmd: [...build.command, ...args],
      cwd: repoRoot,
      env: isolatedEnvironment(dirs.homeDir, {
        TZ: 'UTC',
        LANG: 'C.UTF-8',
        ...(options.webBuildFile
          ? { GARCON_WEB_BUILD_FILE: options.webBuildFile }
          : { GARCON_WEB_BUILD_DIR: join(repoRoot, WEB_BUILD_FIXTURE) }),
        ...options.environment,
        ...(options.workflowLive ? WORKFLOW_LIVE_ENVIRONMENT[options.workflowLive] : {}),
        PATH: path,
        ...(options.terminalFixture === 'quiet-shell' ? { GARCON_TERMINAL_SHELL: join(path, 'quiet-terminal') } : {}),
        ...(options.projectFixture ? FIXTURE_GIT_ENV : {}),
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
        token: session === null
          ? (unprovisioned || options.auth === 'disabled' ? '' : await fixtureAuthToken(baseUrl, credentials))
          : session,
        credentials,
        dirs,
        fixture,
        pid: child.pid,
        startupMs,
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
