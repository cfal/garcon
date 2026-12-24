import { afterEach, describe, expect, test } from 'bun:test';
import { lstat, readFile, readdir, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { resolve } from 'node:path';
import { CHAT_MESSAGES_MAX_LIMIT } from '../../../contract/chat-view.js';
import { isolatedEnvironment } from '../../../integration-tests/support/garcon-process.js';
import { runFixtureGit } from '../../../integration-tests/support/git-fixture.js';
import { readLedgerSnapshot } from '../../../integration-tests/support/ledger-fixture.js';
import { FIXTURE_GIT_ENV, startServer, type ServerBuild, type StartedServer } from '../environment.js';

const repoRoot = resolve(import.meta.dir, '../../..');
const probe: ServerBuild = { label: 'probe', command: [process.execPath, resolve(import.meta.dir, 'fixtures/probe-server.ts')] };

const started: StartedServer[] = [];
async function start(options: Parameters<typeof startServer>[2] = {}): Promise<StartedServer> {
  const server = await startServer(repoRoot, probe, options);
  started.push(server);
  return server;
}
afterEach(async () => {
  await Promise.all(started.splice(0).map((server) => server.stop()));
});

async function fixtureModelEndpoint(server: StartedServer): Promise<{ baseUrl: string; apiKey: string }> {
  const stored = JSON.parse(await readFile(join(server.dirs.configDir, 'api-providers.json'), 'utf8')) as {
    apiProviders: [{ endpoints: [{ baseUrl: string; apiKey: string }] }];
  };
  return stored.apiProviders[0].endpoints[0];
}

function requestModel(baseUrl: string): Promise<Response> {
  return fetch(`${baseUrl}/chat/completions`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      model: 'synthetic', stream: true,
      messages: [{ role: 'user', content: 'Synthetic prompt' }],
    }),
    signal: AbortSignal.timeout(1_000),
  });
}

describe('startServer', () => {
  test('seeds paging with a fixed view and more than one page of equal rows', async () => {
    const { dirs } = await start({ account: 'none', transcriptFixture: 'replay-pages' });
    const { viewId, lastOrdinal, rows } = readLedgerSnapshot(dirs.workspaceDir, '1000000000000001');
    expect(viewId).toBe('55555555-5555-4555-8555-555555555555');
    expect(lastOrdinal).toBe(CHAT_MESSAGES_MAX_LIMIT + 2);
    expect(rows.map(row => row.ordinal)).toEqual(Array.from({ length: lastOrdinal }, (_, i) => i + 1));
    expect(rows[0]?.kind).toBe('provider-row');
    expect(rows[0]?.payload_json).toContain('Synthetic equal reply.');
    expect(new Set(rows.map(row => row.payload_json)).size).toBe(1);
  });

  test('observes a request to the credential-free model fixture without releasing its response', async () => {
    const server = await start({ account: 'none', modelFixture: 'openai-sse' });
    const endpoint = await fixtureModelEndpoint(server);
    expect(endpoint.apiKey).toBe('');
    expect(new URL(endpoint.baseUrl).hostname).toBe('127.0.0.1');
    if (!server.waitForModelRequest || !server.releaseModelResponse) throw new Error('Missing held model turn');
    let requested = false;
    let responded = false;
    const observed = server.waitForModelRequest().then(() => { requested = true; });
    await new Promise<void>((resolve) => setImmediate(resolve));
    expect(requested).toBeFalse();
    const response = requestModel(endpoint.baseUrl).then((reply) => {
      responded = true;
      return reply;
    });
    await observed;
    expect(responded).toBeFalse();
    server.releaseModelResponse();
    const reply = await response;
    expect(reply.status).toBe(200);
    expect(await reply.text()).toContain('Synthetic assistant reply');
  });

  test('keeps the next model response held after a restart', async () => {
    const server = await start({ account: 'none', modelFixture: 'openai-sse-ledger' });
    const { baseUrl } = await fixtureModelEndpoint(server);
    if (!server.releaseModelResponse) throw new Error('Missing initial held model turn');
    const first = requestModel(baseUrl);
    server.releaseModelResponse();
    expect(await (await first).text()).toContain('Synthetic assistant reply');

    const restarted = await server.restart();
    started.push(restarted);
    if (!restarted.waitForModelRequest || !restarted.releaseModelResponse) {
      throw new Error('Missing successor held model turn');
    }
    let received = false;
    const successor = requestModel(baseUrl).then((reply) => {
      received = true;
      return reply;
    });
    await restarted.waitForModelRequest();
    expect(received).toBeFalse();
    restarted.releaseModelResponse();
    expect(await (await successor).text()).toContain('Successor reply');
  });

  test('keeps relative Git dates at the recorded fixture age', async () => {
    const { dirs } = await start({ account: 'none', projectFixture: 'git-empty' });
    const env = isolatedEnvironment(dirs.homeDir, { ...FIXTURE_GIT_ENV, LC_ALL: 'C' });
    await Bun.$`git commit --allow-empty -m fixture`.cwd(dirs.projectDir).env(env).quiet();
    const date = await Bun.$`git log -1 --date=relative --format=%cd`.cwd(dirs.projectDir).env(env).text();
    expect(date.trim()).toBe('11 months ago');
  });

  test('seeds the same Git objects, with fake gh only in the GH fixture', async () => {
    const git = await start({ account: 'none', projectFixture: 'git' });
    const gh = await start({ account: 'none', projectFixture: 'gh' });
    const commit = (server: StartedServer) => runFixtureGit(server.dirs.projectDir, 'rev-parse', 'HEAD');
    expect(await commit(git)).toMatch(/^[0-9a-f]{40}\n$/);
    expect(await commit(git)).toBe(await commit(gh));
    expect(await runFixtureGit(git.dirs.projectDir, 'status', '--porcelain')).toBe(' M example.txt\n');
    expect(Bun.which('gh', { PATH: join(git.dirs.root, 'bin') })).toBeNull();
    expect(Bun.which('gh', { PATH: join(gh.dirs.root, 'bin') })).toBe(join(gh.dirs.root, 'bin', 'gh'));
  });

  test('seeds an unborn main branch for initial commits', async () => {
    const { dirs } = await start({ account: 'none', projectFixture: 'git-empty' });
    expect(await runFixtureGit(dirs.projectDir, 'symbolic-ref', '--short', 'HEAD')).toBe('main\n');
    await expect(runFixtureGit(dirs.projectDir, 'rev-parse', '--verify', 'HEAD')).rejects.toThrow('Needed a single revision');
    expect(await readdir(dirs.projectDir)).toEqual(['.git']);
  });

  test('seeds a local remote with an unseen fast-forward and a divergent change', async () => {
    const { dirs } = await start({ account: 'none', projectFixture: 'git-remote' });
    const git = (...args: string[]) => runFixtureGit(dirs.projectDir, ...args);
    expect(await git('remote', 'get-url', 'origin')).toBe(`${join(dirs.root, 'remote.git')}\n`);
    expect(await git('rev-parse', 'main')).toBe(await git('rev-parse', 'origin/main'));
    expect(await git('config', '--get', 'remote.origin.followRemoteHEAD')).toBe('never\n');
    await git('fetch', 'origin');
    expect(await git('for-each-ref', '--format=%(refname)', 'refs/remotes/origin/HEAD')).toBe('');
    expect(await git('diff', '--name-only', 'main', 'origin/main')).toBe('remote.txt\n');
    expect(await git('diff', '--name-only', 'diverged-local', 'origin/diverged')).toBe('example.txt\n');
    expect(await git('rev-parse', '--symbolic-full-name', 'diverged-local@{upstream}')).toBe('refs/remotes/origin/diverged\n');
  });

  test('exposes only private links to sh, bash and git, regardless of the parent PATH', async () => {
    const harnessPath = process.env.PATH;
    process.env.PATH = '/agent-clis-on-this-machine:/usr/bin:/bin';
    try {
      const server = await start({ account: 'none', environment: { PATH: '/usr/bin:/bin' } });
      const response = await fetch(`${server.baseUrl}/api/v1/path`);
      const path = join(server.dirs.root, 'bin');
      expect(await response.text()).toBe(path);
      expect((await stat(path)).mode & 0o777).toBe(0o700);
      expect((await readdir(path)).sort()).toEqual(['bash', 'git', 'sh']);
      for (const tool of ['bash', 'git', 'sh']) {
        expect((await lstat(join(path, tool))).isSymbolicLink()).toBe(true);
        expect(Bun.which(tool, { PATH: path })).toBe(join(path, tool));
      }
      expect(Bun.which('zsh', { PATH: path })).toBeNull();
      expect(Bun.which('claude', { PATH: path })).toBeNull();
    } finally {
      if (harnessPath === undefined) delete process.env.PATH;
      else process.env.PATH = harnessPath;
    }
  });

  test('reports a Factory startup failure only after receiving its whole prompt', async () => {
    const server = await start({ account: 'none', agentCliFixture: 'fail-start' });
    const droid = join(server.dirs.root, 'bin', 'droid');
    const run = async (prompt: string) => {
      const child = Bun.spawn({
        cmd: [droid, 'exec'], stdin: 'pipe', stdout: 'ignore', stderr: 'pipe',
        signal: AbortSignal.timeout(3_000),
      });
      if (prompt) await child.stdin.write(prompt);
      await child.stdin.end();
      return { code: await child.exited, stderr: await new Response(child.stderr).text() };
    };
    expect(await run('')).toEqual({ code: 72, stderr: '' });
    expect(await run('Synthetic prompt without a trailing newline')).toEqual({
      code: 71, stderr: 'Synthetic CLI startup failure\n',
    });
  });

  test('reports a Pi startup failure after a complete RPC line without waiting for EOF', async () => {
    const server = await start({ account: 'none', agentCliFixture: 'fail-start' });
    const pi = join(server.dirs.root, 'bin', 'pi');
    const run = async (input: string, endStdin: boolean) => {
      const child = Bun.spawn({
        cmd: [pi, '--mode', 'rpc'], stdin: 'pipe', stdout: 'ignore', stderr: 'pipe',
        signal: AbortSignal.timeout(3_000),
      });
      await child.stdin.write(input);
      if (endStdin) await child.stdin.end();
      return { code: await child.exited, stderr: await new Response(child.stderr).text() };
    };
    const request = '{"type":"prompt","message":"Synthetic prompt"}';
    expect(await run(request, true)).toEqual({ code: 72, stderr: '' });
    expect(await run(`${request}\n`, false)).toEqual({
      code: 71, stderr: 'Synthetic CLI startup failure\n',
    });
  });

  test('closes ACP stdout after initialize arrives without racing process exit', async () => {
    const server = await start({ account: 'none', agentCliFixture: 'fail-start' });
    for (const tool of ['agy', 'cursor-agent']) {
      const child = Bun.spawn({
        cmd: [join(server.dirs.root, 'bin', tool), 'acp'],
        stdin: 'pipe', stdout: 'pipe', stderr: 'pipe',
        signal: AbortSignal.timeout(3_000),
      });
      const stdout = new Response(child.stdout).text();
      await child.stdin.write('{"jsonrpc":"2.0","id":1,"method":"initialize"}\n');
      expect(await stdout).toBe('');
      expect(Bun.peek.status(child.exited)).toBe('pending');
      await child.stdin.end();
      expect(await child.exited).toBe(71);
      expect(await new Response(child.stderr).text()).toBe('Synthetic CLI startup failure\n');
    }
  });

  test('provisions an account and takes a session token by default', async () => {
    const server = await start();
    expect(server.token).toBe('probe-session-token');
    expect(await (await fetch(`${server.baseUrl}/api/v1/auth/status`)).json())
      .toEqual({ needsSetup: false, isAuthenticated: false, authDisabled: false });
    const stored = JSON.parse(await readFile(join(server.dirs.configDir, 'auth.json'), 'utf8')) as { username?: string };
    expect(stored.username).toBe('parity');
  });

  test('restarts as a new process on the same directories, with the session it took', async () => {
    const server = await start();
    await fetch(`${server.baseUrl}/api/v1/things`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name: 'kept' }),
    });
    const restarted = await server.restart();
    started.push(restarted);
    expect(restarted.dirs).toEqual(server.dirs);
    expect(restarted.token).toBe(server.token);
    expect(restarted.pid).not.toBe(server.pid);
    expect(await (await fetch(`${restarted.baseUrl}/api/v1/things`)).json()).toMatchObject({ items: [{ id: expect.any(String) }] });
    await expect(fetch(`${server.baseUrl}/api/v1/auth/status`, { signal: AbortSignal.timeout(2_000) })).rejects.toThrow();
  });

  test('seeds private files and directories under config/ and workspace/', async () => {
    const server = await start({
      account: 'none',
      files: {
        'workspace/executors.json': '{"version":1,"executors":[]}',
        'workspace/nested/deep/state.json': '{}',
        'config/extra.json': '{}',
      },
    });
    const mode = async (path: string) => (await stat(path)).mode & 0o777;
    expect(await mode(join(server.dirs.workspaceDir, 'executors.json'))).toBe(0o600);
    expect(await mode(join(server.dirs.configDir, 'extra.json'))).toBe(0o600);
    expect(await mode(server.dirs.workspaceDir)).toBe(0o700);
    expect(await mode(server.dirs.configDir)).toBe(0o700);
    expect(await mode(join(server.dirs.workspaceDir, 'nested'))).toBe(0o700);
    expect(await mode(join(server.dirs.workspaceDir, 'nested/deep'))).toBe(0o700);
    expect(await mode(join(server.dirs.workspaceDir, 'nested/deep/state.json'))).toBe(0o600);
  });

  test('seeds project tree permissions independently of the host umask', async () => {
    const previous = process.umask(0o077);
    try {
      const server = await start({
        account: 'none',
        files: { 'project/nested/deep/sample.txt': 'sample' },
      });
      const mode = async (path: string) => (await stat(join(server.dirs.projectDir, path))).mode & 0o777;
      expect(await mode('nested')).toBe(0o775);
      expect(await mode('nested/deep')).toBe(0o775);
      expect(await mode('nested/deep/sample.txt')).toBe(0o664);
    } finally {
      process.umask(previous);
    }
  });

  test('starts without an account when a scenario asks for none', async () => {
    const server = await start({ account: 'none' });
    expect(server.token).toBe('');
    expect(server.credentials).toEqual({ username: 'parity', password: '' });
    await expect(readFile(join(server.dirs.configDir, 'auth.json'))).rejects.toMatchObject({ code: 'ENOENT' });
  });

  test('starts with authentication disabled when a scenario asks for it, and takes no token', async () => {
    const server = await start({ account: 'none', auth: 'disabled' });
    expect(server.token).toBe('');
    expect(await (await fetch(`${server.baseUrl}/api/v1/auth/status`)).json())
      .toEqual({ needsSetup: false, isAuthenticated: true, authDisabled: true });
    const login = await fetch(`${server.baseUrl}/api/v1/auth/login`, { method: 'POST' });
    expect(login.status).toBe(403);
    expect(await login.json()).toMatchObject({ errorCode: 'AUTH_CHANGE_FORBIDDEN' });
    const provisioned = await start({ auth: 'disabled' });
    expect(provisioned.token).toBe('');
    expect(provisioned.credentials.password).not.toBe('');
    expect(JSON.parse(await readFile(join(provisioned.dirs.configDir, 'auth.json'), 'utf8'))).toMatchObject({ username: 'parity' });
  });

  test('passes explicit process overrides to the fixture server', async () => {
    const server = await start({ account: 'none', environment: { PARITY_TEST_MARKER: 'fixture' } });
    expect(await (await fetch(`${server.baseUrl}/api/v1/environment`)).json()).toEqual({ marker: 'fixture' });
  });
});
