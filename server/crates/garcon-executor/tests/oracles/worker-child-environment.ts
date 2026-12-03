import assert from 'node:assert/strict';
import { chmod, readFile, writeFile } from 'node:fs/promises';
import { delimiter, join } from 'node:path';
import { RemoteExecutorClient } from '../../../../legacy/server/remote/client/executor-client.js';
import { WebSocketLink } from '../../../../legacy/server/remote/transport/websocket-link.js';

const [binary, root] = process.argv.slice(2) as [string, string];
const capture = join(root, 'children.jsonl');
const source = await readFile(new URL('../fixtures/worker-child-environment.ts', import.meta.url), 'utf8');
for (const name of ['amp', 'claude', 'cursor-agent', 'codex', 'gh']) {
  const executable = join(root, name);
  await writeFile(executable, '#!' + process.execPath + '\n' + source);
  await chmod(executable, 0o700);
}

const executorId = '22222222-2222-4222-8222-222222222222';
const secret = Buffer.alloc(32, 7).toString('base64url');
const link = new WebSocketLink({ role: 'controller', executorId, secret, noTls: true });
const ready = Promise.withResolvers<void>();
const signal = AbortSignal.timeout(30_000);
const client = new RemoteExecutorClient(executorId, link, undefined, ready.reject);
const unsubscribe = client.onAvailabilityChanged(value => {
  if (value === 'ready') ready.resolve();
  if (value === 'disposed') ready.reject(new Error('Worker shut down before readiness'));
});
signal.addEventListener('abort', () => ready.reject(signal.reason), { once: true });

const url = new URL(link.listen());
url.hostname = '127.0.0.1';
url.hash = 'secret=' + secret;
const worker = Bun.spawn([binary, '--config-dir', root, '--no-tls'], {
  env: {
    PATH: root + delimiter + (process.env.PATH ?? ''),
    HOME: root,
    GARCON_CONTROLLER_URL: url.href,
    GARCON_CODEX_CLI: join(root, 'codex'),
    ENV_CAPTURE: capture,
    ENV_SENTINEL: 'preserved',
  },
  stdin: 'ignore',
  stdout: 'pipe',
  stderr: 'pipe',
  signal,
});
const output = Promise.all([new Response(worker.stdout).text(), new Response(worker.stderr).text()]);
try {
  await Promise.race([
    ready.promise,
    worker.exited.then(code => Promise.reject(new Error('Worker exited before readiness: ' + code))),
  ]);
  const query = async (id: string, model: string) => {
    const agent = await client.getAgentIntegration(id, { signal });
    return agent.singleQuery!.run({
      prompt: 'synthetic', model, thinkingMode: 'medium',
      settings: agent.settings.defaults(), endpoint: null, signal,
    });
  };
  for (const id of ['amp', 'claude', 'cursor']) {
    const agent = await client.getAgentIntegration(id, { signal });
    assert.equal((await agent.auth!.status(signal)).authenticated, true, id);
  }
  assert.equal(await query('amp', 'smart'), 'synthetic');
  await assert.rejects(query('claude', 'sonnet'), /Claude Code 2\.1\.237 is unsupported/);
  assert.equal(await query('codex', 'gpt-5.4'), 'synthetic');
  assert.equal((await (await client.getGhService({ signal })).getStatus({ signal })).login, 'synthetic');
  const codex = await client.getAgentIntegration('codex', { signal });
  assert.equal((await codex.auth!.launchLogin!()).deviceAuth?.code, 'AAAA-BBBB');

  const records = (await readFile(capture, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.deepEqual(records.map(record => [record.tool, record.command].join(':')).sort(), [
    'amp:query', 'amp:usage', 'claude:--version', 'claude:auth status',
    'codex:login --device-auth', 'codex:login status', 'codex:query',
    'cursor-agent:status --format json', 'gh:auth status --json hosts',
  ]);
  for (const record of records) {
    assert.equal(record.sentinel, 'preserved');
    assert.equal(record.runtime, 'executor');
    assert.equal(record.configDir, root);
    assert.equal(record.credential, record.command === 'login --device-auth' ? '' : null);
  }
} catch (error) {
  worker.kill();
  const [stdout, stderr] = await output;
  throw new Error(stdout + stderr, { cause: error });
} finally {
  unsubscribe();
  worker.kill();
  await worker.exited;
  await client.dispose();
  await link.dispose();
}
