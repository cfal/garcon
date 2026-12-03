import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import { createServer, type AddressInfo, type Socket } from 'node:net';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { Readable } from 'node:stream';
import { fixtureAuthToken, prepareFixtureAuth } from '../../../../../integration-tests/support/fixture-auth.ts';
import { RemoteExecutorClient } from '../../../../legacy/server/remote/client/executor-client.js';
import { WebSocketLink } from '../../../../legacy/server/remote/transport/websocket-link.js';

const [binary, role, root] = process.argv.slice(2) as [string, 'server' | 'controller' | 'executor', string];
const executorId = '22222222-2222-4222-8222-222222222222';
const signInUrl = 'https://example.test/authorize/synthetic-login';
const loopback = '127.0.0.1';
const lock = '.garcon-workspace.lock';
const failures: Error[] = [];

for (const signal of ['SIGHUP', 'SIGQUIT'] as const) {
  const home = join(root, signal);
  const config = join(home, 'config');
  const workspace = join(home, 'workspace');
  const data = role === 'executor' ? join(config, 'executor') : config;
  const endpoint = join(data, '.ipc', 'cli.sock');
  const predecessor = join(data, 'runtime.json');
  const leases = [join(data, lock), ...(role === 'executor' ? [] : [join(workspace, lock)])];
  await mkdir(home);
  const credentials = role === 'server' ? await prepareFixtureAuth(config) : undefined;

  const sockets = new Set<Socket>();
  const guard = createServer(socket => {
    sockets.add(socket);
    socket.once('close', () => sockets.delete(socket));
    socket.resume();
  });
  guard.listen(0, loopback);
  await once(guard, 'listening');
  const pidFile = join(home, 'login.pid');
  const login = join(home, 'claude');
  // Closing the fixture socket also stops the login if the server crashes.
  await writeFile(login, `#!${process.execPath}
import { connect } from 'node:net';
import { writeFileSync } from 'node:fs';
if (Bun.argv.slice(2).join(' ') !== 'auth login') process.exit(2);
const socket = connect(${(guard.address() as AddressInfo).port}, ${JSON.stringify(loopback)}, () => {
  writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));
  console.log(${JSON.stringify(signInUrl)});
});
socket.on('close', () => process.exit());
`, { mode: 0o700 });

  const args = ['--config-dir', config, '--project-base-dir', home, '--bind-address', loopback];
  if (role === 'executor') args.push('--listen', '0', '--no-tls');
  else args.push('--workspace-dir', workspace, '--port', '0');
  const child = Bun.spawn([binary, ...args], {
    env: { HOME: home, PATH: process.env.PATH, CLAUDE_BINARY: login },
    stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
  });
  const stderr = new Response(child.stderr).text();
  const stdout: string[] = [];
  const ready = Promise.withResolvers<string>();
  const read = (async () => {
    for await (const line of createInterface({ input: Readable.from(child.stdout) })) {
      stdout.push(line);
      if (role === 'executor' ? line.includes('"type":"executor-listening"') : line.startsWith('[server] Started at ')) {
        ready.resolve(line);
      }
    }
    ready.reject(new Error('process exited before readiness'));
  })();
  let link: WebSocketLink | undefined;
  let remote: RemoteExecutorClient | undefined;
  let providerPid: number | undefined;
  try {
    const deadline = AbortSignal.timeout(15_000);
    const aborted = new Promise<never>((_resolve, reject) => {
      deadline.addEventListener('abort', () => reject(deadline.reason), { once: true });
    });
    await Promise.race([aborted, (async () => {
      const listening = await ready.promise;
      assert.ok((await stat(endpoint)).isSocket());
      await assert.rejects(stat(predecessor), { code: 'ENOENT' });
      for (const lease of leases) assert.ok((await stat(lease)).isDirectory());

      if (role === 'executor') {
        const address = new URL(JSON.parse(listening).url);
        assert.equal(address.hostname, loopback);
        const { secret } = JSON.parse(await readFile(join(data, 'executor-secret.json'), 'utf8'));
        link = new WebSocketLink({ role: 'controller', executorId, secret, noTls: true });
        const attached = Promise.withResolvers<void>();
        remote = new RemoteExecutorClient(executorId, link, undefined, attached.reject);
        const unsubscribe = remote.onAvailabilityChanged(value => {
          if (value === 'ready') attached.resolve();
        });
        try {
          link.dial(address.href);
          await attached.promise;
          const claude = await remote.getAgentIntegration('claude', { signal: deadline });
          assert.equal((await claude.auth!.launchLogin!()).deviceAuth?.url, signInUrl);
        } finally { unsubscribe(); }
      } else if (credentials) {
        const baseUrl = /^\[server\] Started at (http:\/\/\S+)/.exec(listening)?.[1];
        assert.ok(baseUrl, listening);
        const token = await fixtureAuthToken(baseUrl, credentials);
        const response = await fetch(`${baseUrl}/api/v1/agents/auth/login`, {
          method: 'POST',
          headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
          body: JSON.stringify({ agentId: 'claude', executorId: 'local' }),
          signal: deadline,
        });
        assert.equal((await response.json()).deviceAuth?.url, signInUrl);
        assert.equal(response.status, 200);
      }
      if (role !== 'controller') {
        providerPid = Number(await readFile(pidFile, 'utf8'));
        process.kill(providerPid, 0);
      }

      child.kill(signal);
      assert.equal(await child.exited, 0, `${role} did not exit cleanly after ${signal}`);
      await read;
      if (role === 'executor') {
        for (const line of stdout) assert.doesNotThrow(() => JSON.parse(line), line);
      } else {
        assert.equal(stdout.filter(line => line === '[server] server: shutting down...').length, 1);
      }
      for (const path of [endpoint, predecessor, ...leases]) await assert.rejects(stat(path), { code: 'ENOENT' });
      if (providerPid !== undefined) {
        assert.throws(() => process.kill(providerPid!, 0), { code: 'ESRCH' });
      }
    })()]);
  } catch (error) {
    child.kill('SIGKILL');
    await child.exited;
    await read;
    failures.push(new Error(`${role} ${signal}\n${stdout.join('\n')}\n${await stderr}`, { cause: error }));
  } finally {
    await remote?.dispose();
    await link?.dispose();
    for (const socket of sockets) socket.destroy();
    guard.close();
  }
}

if (failures.length) throw new AggregateError(failures, 'orderly shutdown failed');
