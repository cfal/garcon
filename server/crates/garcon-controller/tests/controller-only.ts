import assert from 'node:assert/strict';
import { mkdir, readFile, realpath, rm, stat } from 'node:fs/promises';
import { join } from 'node:path';

assert.equal(Bun.version, '1.4.3');
const [binary, root] = Bun.argv.slice(2) as [string, string];
const failShutdown = Bun.argv[4] === 'fail-shutdown';
const config = join(root, 'config');
const workspace = join(root, 'workspace');
const build = join(root, 'web');
await mkdir(build);
await Bun.write(join(build, 'index.html'), '<!doctype html><title>Garcon</title><p>Controller-only fixture</p><script src="__GARCON_RUNTIME_BASE_PATH__/_app/fixture.js"></script>');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('GARCON_')));
env.GARCON_WEB_BUILD_DIR = build;

const child = Bun.spawn([binary, '--config-dir', config, '--workspace-dir', workspace,
  '--port', '0', '--bind-address', '127.0.0.1', '--base-path', '/fixture'], {
  env, stdout: 'pipe', stderr: 'pipe',
});
const logs = Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text()]);
const runtimePath = join(config, 'runtime.json');
let passed = false;
try {
  const deadline = performance.now() + 10_000;
  while (!(await Bun.file(runtimePath).exists())) {
    assert.equal(child.exitCode, null, 'controller exited before publishing readiness');
    assert.ok(performance.now() < deadline, 'controller did not publish readiness');
    await Bun.sleep(10);
  }
  const runtime = JSON.parse(await readFile(runtimePath, 'utf8'));
  assert.equal(runtime.pid, child.pid);
  assert.equal(runtime.workspaceDir, await realpath(workspace));
  assert.equal(new URL(runtime.baseUrl).pathname, '/fixture');
  assert.equal(await Bun.file(join(config, 'executor', 'runtime.json')).exists(), false);

  const get = (path: string, authenticate = true) => fetch(`${runtime.baseUrl}${path}`, {
    headers: authenticate ? { Authorization: `Bearer ${runtime.localCapability}` } : {},
    signal: AbortSignal.timeout(4000),
  });
  const cli = await get('/api/v1/cli/context');
  assert.equal(cli.status, 200);
  assert.equal((await cli.json()).serverInstanceId, runtime.instanceId);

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
    files: false, git: false, gh: false, terminals: false, directoryCreation: false,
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

    const start = await fetch(`${runtime.baseUrl}/api/v1/chats/start`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${runtime.localCapability}`, 'Content-Type': 'application/json' },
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
  child.kill(process.platform === 'win32' ? 'SIGKILL' : 'SIGTERM');
  const terminator = setTimeout(() => child.kill('SIGKILL'), 4000);
  const exit = await child.exited;
  clearTimeout(terminator);
  const expectedExit = failShutdown ? 1 : 0;
  if (!passed || exit !== expectedExit) console.error((await logs).join('\n'));
  if (passed && process.platform !== 'win32') {
    assert.equal(exit, expectedExit);
    assert.equal(await Bun.file(runtimePath).exists(), false);
    if (failShutdown) {
      assert.ok((await stat(join(workspace, 'chats.json'))).isDirectory());
      await assert.rejects(stat(join(workspace, '.garcon-workspace.lock')), { code: 'ENOENT' });
      assert.match((await logs).join('\n'), /shutdown cleanup error:.*Atomic write of chats\.json failed before rename/);
    }
  }
}
