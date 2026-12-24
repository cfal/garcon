import assert from 'node:assert/strict';
import { mkdir, rm, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { withTimeout } from '../../../../integration-tests/support/deferred.ts';
import { fixtureAuthToken, prepareFixtureAuth } from '../../../../integration-tests/support/fixture-auth.ts';
import { pumpLines } from '../../../../integration-tests/support/garcon-process.ts';

const [binary, root] = Bun.argv.slice(2) as [string, string];
const failShutdown = Bun.argv[4] === 'fail-shutdown';
const config = join(root, 'config');
const workspace = join(root, 'workspace');
const build = join(root, 'web');
await mkdir(build);
await Bun.write(join(build, 'index.html'), '<!doctype html><title>Garcon</title><p>Controller-only fixture</p><script src="__GARCON_RUNTIME_BASE_PATH__/_app/fixture.js"></script>');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('GARCON_')));
env.GARCON_WEB_BUILD_DIR = build;
const credentials = await prepareFixtureAuth(config);

const child = Bun.spawn([binary, '--without-local-executor', '--config-dir', config, '--workspace-dir', workspace,
  '--port', '0', '--bind-address', '127.0.0.1', '--base-path', '/fixture'], {
  env, stdout: 'pipe', stderr: 'pipe',
});
const ready = Promise.withResolvers<string>();
const lines: string[] = [];
const logs = Promise.all([
  pumpLines(child.stdout, 'stdout', () => {}, line => {
    lines.push(line);
    const url = /Started at (http:\/\/\S+)/.exec(line)?.[1];
    if (url) ready.resolve(url);
  }),
  pumpLines(child.stderr, 'stderr', () => {}, line => { lines.push(line); }),
]);
const runtimePath = join(config, 'runtime.json');
let passed = false;
try {
  const baseUrl = await withTimeout(Promise.race([ready.promise, child.exited.then(code => {
    throw new Error(`controller exited (${code}) before publishing web readiness`);
  })]), 30_000, () => 'controller did not publish web readiness');
  assert.equal(new URL(baseUrl).pathname, '/fixture');
  assert.ok((await stat(join(workspace, '.garcon-workspace.lock'))).isDirectory());
  assert.equal(await Bun.file(runtimePath).exists(), false);
  assert.equal(await Bun.file(join(config, 'executor', 'runtime.json')).exists(), false);
  const token = await fixtureAuthToken(baseUrl, credentials);

  const get = (path: string, authenticate = true) => fetch(`${baseUrl}${path}`, {
    headers: authenticate ? { Authorization: `Bearer ${token}` } : {},
    signal: AbortSignal.timeout(4000),
  });
  const cli = await get('/api/v1/cli/context');
  assert.equal(cli.status, 404);

  const inventory = await get('/api/v1/executors');
  assert.equal(inventory.status, 200);
  const { executors } = await inventory.json();
  assert.equal(executors.length, 1);
  const [local] = executors;
  assert.equal(local.id, 'local');
  assert.equal(local.availability, 'offline');
  assert.equal(local.projectBasePath, null);
  assert.equal(local.instanceId, null);
  assert.deepEqual(local.lastError, { code: 'UNAVAILABLE', message: 'Local executor is unavailable' });
  assert.deepEqual(local.executorServices, {
    files: false, git: false, gh: false, terminals: false, directoryCreation: false, browser: false, scriptEvaluation: false,
  });

  for (const name of ['snippets', 'preambles']) {
    const response = await get(`/api/v1/${name}`);
    assert.equal(response.status, 200);
    const snapshot = await response.json();
    assert.ok(Array.isArray(snapshot[name]));
    assert.ok(Number.isSafeInteger(snapshot.revision));
  }

  for (const executor of ['', '&executorId=local']) {
    const response = await get(`/api/v1/projects/resolve?projectPath=${encodeURIComponent(root)}${executor}`);
    assert.equal(response.status, 503);
    assert.equal((await response.json()).errorCode, 'EXECUTOR_UNAVAILABLE');
  }

  for (const executor of [undefined, 'local']) {
    const models = await get(`/api/v1/models${executor ? '?executorId=local' : ''}`);
    assert.equal(models.status, 503);
    assert.equal((await models.json()).errorCode, 'EXECUTOR_UNAVAILABLE');

    const start = await fetch(`${baseUrl}/api/v1/chats/start`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
      signal: AbortSignal.timeout(4000),
      body: JSON.stringify({
        origin: 'interactive',
        executorId: executor,
        chatId: '1787000000000000',
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        agentId: 'direct-openai-compatible',
        projectPath: root,
        model: 'synthetic',
        permissionMode: 'default',
        thinkingMode: 'none',
        agentSettings: { ownerId: 'direct-openai-compatible', schemaVersion: 1, values: {} },
        command: 'Synthetic prompt',
      }),
    });
    assert.equal(start.status, 503);
    assert.equal((await start.json()).errorCode, 'EXECUTOR_UNAVAILABLE');
  }

  const chats = await get('/api/v1/chats');
  assert.equal(chats.status, 200);
  assert.deepEqual((await chats.json()).sessions, []);

  for (const path of ['/', '/chat/1787000000000000']) {
    const response = await get(path, false);
    assert.equal(response.status, 200);
    assert.match(response.headers.get('content-type') ?? '', /^text\/html/);
    const html = await response.text();
    assert.match(html, /Controller-only fixture/);
    assert.match(html, /src="\/fixture\/_app\/fixture\.js"/);
  }
  if (failShutdown) {
    const registry = join(workspace, 'chats.json');
    await rm(registry, { force: true });
    await mkdir(registry);
  }
  passed = true;
} finally {
  if (child.exitCode === null && child.signalCode === null) child.kill(process.platform === 'win32' ? 'SIGKILL' : 'SIGTERM');
  const terminator = setTimeout(() => child.kill('SIGKILL'), 4000);
  const exit = await child.exited;
  clearTimeout(terminator);
  const expectedExit = failShutdown ? 1 : 0;
  await logs;
  if (!passed || exit !== expectedExit) console.error(lines.join('\n'));
  if (passed && process.platform !== 'win32') {
    assert.equal(exit, expectedExit);
    assert.equal(await Bun.file(runtimePath).exists(), false);
    if (failShutdown) {
      assert.ok((await stat(join(workspace, 'chats.json'))).isDirectory());
      await assert.rejects(stat(join(workspace, '.garcon-workspace.lock')), { code: 'ENOENT' });
      assert.match(lines.join('\n'), /shutdown cleanup error:.*Atomic write of chats\.json failed before rename/);
    }
  }
}
