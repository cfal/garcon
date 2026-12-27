import { expect, test } from 'bun:test';
import { EventEmitter, once } from 'node:events';
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { connect, createServer, type AddressInfo, type Socket } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import type { TicketBootstrap, TicketPage, TicketWriteResult } from '../../../contract/tickets.js';
import type { ExecutorsChangedMessage } from '../../../contract/ws-events.js';
import type { TicketsInvalidatedMessage } from '../../../contract/ws-revision-invalidations.js';
import { BoundedLog } from '../../support/bounded-log.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { setExecutorCliPolicy, spawnCli } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { ExecutorProcess, exportControllerConnection, remoteBackendsForTrace } from '../../support/execution-backend.js';
import { fixtureAuthToken, prepareFixtureAuth } from '../../support/fixture-auth.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { controllerLaunch, isolatedEnvironment, pumpLines } from '../../support/garcon-process.js';
import { recordSuiteLaunch } from '../../support/suite-launch-evidence.js';

const repo = fileURLToPath(new URL('../../..', import.meta.url));
const guardMs = 10_000;
const project = 'Synthetic CLI grants';
const description = 'Synthetic ticket payload. '.repeat(64);
type Peer = 'controller' | 'worker';

function wireWitness(onFrame: (bytes: number) => void) {
  let header = true;
  let pending = Buffer.alloc(0);
  return (chunk: Buffer) => {
    pending = Buffer.concat([pending, chunk]);
    if (header) {
      const end = pending.indexOf('\r\n\r\n');
      if (end < 0) return;
      pending = pending.subarray(end + 4);
      header = false;
    }
    while (pending.length >= 2) {
      const length = pending[1]! & 0x7f;
      const extended = length === 127 ? 8 : length === 126 ? 2 : 0;
      const frameHeader = 2 + extended + ((pending[1]! & 0x80) ? 4 : 0);
      if (pending.length < frameHeader) return;
      const bytes = extended === 8 ? Number(pending.readBigUInt64BE(2)) : extended === 2 ? pending.readUInt16BE(2) : length;
      if (pending.length < frameHeader + bytes) return;
      if ((pending[0]! & 0x0f) === 2) onFrame(bytes);
      pending = pending.subarray(frameHeader + bytes);
    }
  };
}

function relayDirection(source: Socket, target: Socket) {
  let large = 0;
  let requestFrames = 0;
  let sentLarge = 0;
  let held = false;
  let pending: Buffer[] = [];
  let queued = 0;
  const changes = new EventEmitter();
  const observe = wireWitness(bytes => {
    if (bytes > 96) requestFrames += 1;
    if (bytes > 1024) { large += 1; changes.emit('frame'); }
  });
  const sent = wireWitness(bytes => { if (bytes > 1024) sentLarge += 1; });
  const write = (bytes: Buffer) => {
    if (target.destroyed) return;
    if (!target.write(bytes)) {
      source.pause();
      target.once('drain', () => source.resume());
    }
    sent(bytes);
  };
  source.on('data', (bytes: Buffer) => {
    observe(bytes);
    if (!held) write(bytes);
    else {
      pending.push(bytes);
      queued += bytes.length;
      if (queued >= 128 * 1024) source.pause();
    }
  });
  source.on('close', () => changes.emit('frame'));
  return {
    get large() { return large; },
    get requestFrames() { return requestFrames; },
    get sentLarge() { return sentLarge; },
    hold() { held = true; },
    release() {
      held = false;
      for (const bytes of pending) write(bytes);
      pending = [];
      queued = 0;
      if (!target.writableNeedDrain) source.resume();
    },
    async waitForLarge(count: number) {
      await withTimeout((async () => {
        while (large < count) {
          if (source.destroyed) throw new Error('Link closed before the expected frame');
          await once(changes, 'frame');
        }
      })(), guardMs, () => `Expected ${count} large frames, saw ${large}`);
    },
  };
}

async function startLinkRelay(target: URL, dialer: Peer) {
  const links: Array<{ controller: ReturnType<typeof relayDirection>; worker: ReturnType<typeof relayDirection>; disconnect(): void }> = [];
  const sockets = new Set<Socket>();
  const server = createServer(client => {
    const upstream = connect(Number(target.port), '127.0.0.1');
    sockets.add(client);
    sockets.add(upstream);
    const disconnect = () => { client.destroy(); upstream.destroy(); };
    for (const socket of [client, upstream]) {
      socket.on('error', disconnect);
      socket.on('close', () => { sockets.delete(socket); disconnect(); });
    }
    const outgoing = relayDirection(client, upstream);
    const incoming = relayDirection(upstream, client);
    links.push({ controller: dialer === 'controller' ? outgoing : incoming,
      worker: dialer === 'worker' ? outgoing : incoming, disconnect });
  });
  const ready = once(server, 'listening');
  server.listen(0, '127.0.0.1');
  await ready;
  const url = new URL(target);
  url.port = String((server.address() as AddressInfo).port);
  return { url: url.href, links, async close() {
    for (const socket of sockets) socket.destroy();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  } };
}

function directories(root: string) {
  return { root, config: join(root, 'config'), workspace: join(root, 'workspace'), project: join(root, 'project'), home: join(root, 'home') };
}

async function startController(dirs: ReturnType<typeof directories>) {
  const { controller, command } = controllerLaunch(repo);
  const auth = await prepareFixtureAuth(dirs.config, 'synthetic-owner');
  const env = isolatedEnvironment(dirs.home);
  await mkdir(env.TMPDIR!, { recursive: true });
  const child = Bun.spawn([...command, '--config-dir', dirs.config, '--workspace-dir', dirs.workspace,
    '--project-base-dir', dirs.project, '--bind-address', '127.0.0.1', '--port', '0'], { cwd: repo, env, stdout: 'pipe', stderr: 'pipe' });
  const ready = Promise.withResolvers<string>();
  const log = new BoundedLog<string>(40);
  const line = (text: string) => {
    log.push(text);
    const address = /Started at (http:\/\/\S+)/.exec(text)?.[1];
    if (address) ready.resolve(address);
  };
  const pumps = [pumpLines(child.stdout, 'stdout', () => {}, line), pumpLines(child.stderr, 'stderr', () => {}, line)];
  const stop = async () => {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
    try { await withTimeout(child.exited, guardMs, () => 'Controller did not shut down'); }
    catch (error) { child.kill('SIGKILL'); await child.exited; throw error; }
    finally { await Promise.all(pumps); }
  };
  try {
    await recordSuiteLaunch('controller', controller);
    const base = await withTimeout(Promise.race([ready.promise, child.exited.then(code => {
      throw new Error(`Controller exited during startup (${code})\n${log.values().join('\n')}`);
    })]), guardMs, () => `Controller did not report readiness\n${log.values().join('\n')}`);
    return { base, authToken: await fixtureAuthToken(base, auth), stop };
  } catch (error) { await stop(); throw error; }
}

async function heldProjectProbe(worker: ReturnType<typeof directories>) {
  const cwd = join(worker.project, 'held-project');
  const tools = join(worker.root, 'tools');
  await Promise.all([mkdir(cwd, { recursive: true }), mkdir(tools, { recursive: true })]);
  const entered = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  let calls = 0;
  const gate = Bun.serve({ hostname: '127.0.0.1', port: 0, async fetch() {
    calls += 1;
    entered.resolve();
    await release.promise;
    return new Response(null, { status: 204 });
  } });
  const path = isolatedEnvironment(worker.home).PATH!;
  const git = Bun.which('git');
  if (!git) { gate.stop(true); throw new Error('Expected git on PATH'); }
  const shim = join(tools, 'git');
  try {
    await writeFile(shim, `#!${process.execPath}
if (process.cwd() === ${JSON.stringify(cwd)} && process.argv.slice(2).includes('--git-common-dir')) {
  const reply = await fetch(${JSON.stringify(gate.url.href)}, { proxy: false });
  if (reply.status !== 204) process.exit(100);
}
const child = Bun.spawn([${JSON.stringify(git)}, ...process.argv.slice(2)], { stdin: 'inherit', stdout: 'inherit', stderr: 'inherit' });
process.exit(await child.exited);
`, { mode: 0o700 });
    await chmod(shim, 0o700);
  } catch (error) { gate.stop(true); throw error; }
  return {
    cwd, path: `${tools}:${path}`, entered: entered.promise, get calls() { return calls; },
    release: () => release.resolve(), close() { release.resolve(); gate.stop(true); },
  };
}

async function waitForBulk(client: GarconTestClient, id: string, afterIndex: number) {
  const ready = (entry: ExecutorSnapshot) => entry.id === id && entry.bulk?.availability === 'ready';
  const event = await client.waitForEvent((event): event is ExecutorsChangedMessage =>
    event.type === 'executors-changed' && event.executors.some(ready), 'worker bulk activated', { afterIndex, timeoutMs: 30_000 });
  return event.executors.find(ready)!;
}

function launchCli(dirs: ReturnType<typeof directories>, role: 'executor' | 'controller', args: string[]) {
  const child = spawnCli(['--config-dir', dirs.config, '--runtime', role, ...args], {
    cwd: repo, env: cliEnvironment({ HOME: dirs.home }), stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
  }, role);
  let exited = false;
  const done = Promise.all([child.exited.then(code => { exited = true; return code; }),
    new Response(child.stdout).text(), new Response(child.stderr).text()])
    .then(([code, stdout, stderr]) => ({ code, stdout, stderr }));
  return {
    get exited() { return exited; },
    async stop() {
      if (!exited) child.kill('SIGKILL');
      await done;
    },
    async result() {
      try { return await withTimeout(done, guardMs, () => `CLI did not finish: ${args[0]} ${args[1] ?? ''}`); }
      finally { if (!exited) { child.kill('SIGKILL'); await done; } }
    },
  };
}

for (const backend of remoteBackendsForTrace()) {
  test.skipIf(process.platform === 'win32')(`CLI grant fences real executor calls and separates denied dispatch from committed loss (${backend})`, async () => {
    const root = await mkdtemp(join(await realpath(tmpdir()), 'gcg-'));
    const controllerDirs = directories(join(root, 'c'));
    const workerDirs = directories(join(root, 'w'));
    const dialer: Peer = backend === 'remote-controller-dials' ? 'controller' : 'worker';
    const commands: ReturnType<typeof launchCli>[] = [];
    let controller: Awaited<ReturnType<typeof startController>> | undefined;
    let worker: ExecutorProcess | undefined;
    let browser: GarconTestClient | undefined;
    let wire: Awaited<ReturnType<typeof startLinkRelay>> | undefined;
    let probe: Awaited<ReturnType<typeof heldProjectProbe>> | undefined;
    try {
      await Promise.all([controllerDirs, workerDirs].flatMap(dirs => Object.values(dirs).map(path => mkdir(path, { recursive: true }))));
      controller = await startController(controllerDirs);
      const client = browser = await GarconTestClient.connect(controller.base, { authToken: controller.authToken });
      probe = await heldProjectProbe(workerDirs);
      const launch = (connection: Parameters<typeof ExecutorProcess.start>[0]['connection']) =>
        ExecutorProcess.start({ repoRoot: repo, directories: workerDirs, environment: { PATH: probe!.path }, connection });
      const beforeConnect = client.markEvents();
      let id: string;
      if (dialer === 'controller') {
        worker = await launch({ kind: 'listen', port: 0, bindAddress: '127.0.0.1' });
        wire = await startLinkRelay(new URL(await worker.connectionUrl()), dialer);
        const created = await client.post<{ id: string }>('/api/v1/executors', {
          label: 'Synthetic worker', direction: 'controller-connects', noTls: true, connectionUrl: wire.url,
        });
        id = created.id;
      } else {
        const created = await client.post<{ id: string }>('/api/v1/executors', {
          label: 'Synthetic worker', direction: 'executor-connects', noTls: true,
        });
        id = created.id;
        const exported = new URL(await exportControllerConnection({
          repoRoot: repo, configDir: controllerDirs.config, homeDir: controllerDirs.home,
        }, id));
        exported.host = new URL(controller.base).host;
        wire = await startLinkRelay(exported, dialer);
        worker = await launch({ kind: 'dial', url: wire.url });
      }
      await worker.connected();
      const executor = await waitForBulk(client, id, beforeConnect);
      expect(executor).toMatchObject({ allowControllerCli: false, allowExecutorManagement: false });
      expect(wire.links).toHaveLength(2);
      const bulk = wire.links[1]!;
      const allRequests = () => wire!.links.reduce((sum, link) => sum + link.worker.large, 0);
      const grants = (enabled: boolean) => setExecutorCliPolicy(client, id, { mode: enabled ? 'full' : 'off' });
      const management = (enabled: boolean) => setExecutorCliPolicy(client, id, { mode: 'full' }, enabled);
      const invoke = (args: string[], role: 'executor' | 'controller' = 'executor') => {
        const command = launchCli(role === 'executor' ? workerDirs : controllerDirs, role, args);
        commands.push(command);
        return command;
      };
      const tickets = () => client.get<TicketPage>('/api/v1/tickets');
      const { storeId } = await client.get<TicketBootstrap>('/api/v1/tickets/bootstrap');
      const create = (title: string) => ['ticket', 'create', '--project', project, '--title', title, '--description', description,
        '--request-id', crypto.randomUUID(), '--expected-store-id', storeId, '--json'];
      const deniedAtContext = async (title: string) => {
        const before = allRequests();
        const result = await invoke(create(title)).result();
        expect(result).toMatchObject({ code: 3, stdout: '' });
        expect(result.stderr).toMatch(/discovery:.*(?:HTTP 403|Workspace CLI access is not enabled)/);
        expect(allRequests()).toBe(before);
      };
      const initial = await tickets();
      expect(initial.items).toHaveLength(0);
      await deniedAtContext('Denied by default');
      expect((await tickets()).collectionRevision).toBe(initial.collectionRevision);
      expect((await invoke(['chats', '--json'], 'controller').result()).code).toBe(0);

      await grants(true);
      const chatId = '1787000000000123';
      const chat = await client.startChat({
        chatId, executorId: id, agentId: 'shell', model: 'sh', projectPath: workerDirs.project,
        permissionMode: 'default', thinkingMode: 'none',
        agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        command: 'printf syntheticcliwitness',
      });
      await client.waitForTurnTerminal(chatId, chat.turnId);
      await client.waitForProcessing(chatId, false);
      const transcript = await client.getMessages(chatId);
      const anchor = transcript.messages.find(row => row.message.type === 'user-message')!;
      await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      await client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
      for (const [args, expected] of [
        [['chats', '--filter', `id:${chatId}`, '--json'], { chats: [{ chatId }], page: { total: 1 } }],
        [['search', 'syntheticcliwitness', '--filter', `id:${chatId}`, '--json'], { results: [{ chatId }], page: { total: 1 } }],
        [['read', chatId, String(anchor.ordinal), '--json'], { chatId, anchorOrdinal: anchor.ordinal }],
      ] as const) {
        const frames = bulk.worker.requestFrames;
        const result = await invoke([...args]).result();
        expect(result, result.stderr).toMatchObject({ code: 0, stderr: '' });
        expect(JSON.parse(result.stdout)).toMatchObject(expected);
        expect(bulk.worker.requestFrames - frames, args[0]).toBe(1);
      }
      const blockedManagement = await invoke(['executor', 'providers', '--json']).result();
      expect(blockedManagement).toMatchObject({ code: 3, stdout: '' });
      expect(blockedManagement.stderr).toContain('CLI_ACCESS_DENIED');
      await management(true);
      expect((await invoke(['executor', 'providers', '--json']).result()).code).toBe(0);
      expect(await management(false)).toMatchObject({ cliPermissions: { mode: 'full' }, allowExecutorManagement: false });
      const beforeAllowed = allRequests();
      const allowed = await invoke(create('Granted ticket')).result();
      expect(allowed.code, allowed.stderr).toBe(0);
      expect((JSON.parse(allowed.stdout) as TicketWriteResult).ticket).toMatchObject({
        title: 'Granted ticket', createdBy: { kind: 'executor', executorId: id },
      });
      expect(allRequests()).toBe(beforeAllowed + 1);
      const admittedRevision = (await tickets()).collectionRevision;
      expect(admittedRevision).toBe(initial.collectionRevision + 1);

      const beforeHeld = allRequests();
      const withheldRequest = bulk.worker.large + 1;
      const sentBeforeHold = bulk.worker.sentLarge;
      bulk.worker.hold();
      const blocked = invoke(create('Revoked before dispatch'));
      try {
        await bulk.worker.waitForLarge(withheldRequest);
        expect(blocked.exited).toBe(false);
        expect(bulk.worker.sentLarge).toBe(sentBeforeHold);
        expect((await tickets()).collectionRevision).toBe(admittedRevision);
        await grants(false);
      } finally { bulk.worker.release(); }
      const preDispatch = await blocked.result();
      expect(preDispatch).toMatchObject({ code: 3, stdout: '' });
      expect(preDispatch.stderr).toContain('CLI_ACCESS_DENIED');
      expect(preDispatch.stderr).not.toContain('Save not confirmed');
      expect(allRequests()).toBe(beforeHeld + 1);
      expect(bulk.worker.sentLarge).toBe(sentBeforeHold + 1);
      expect((await tickets()).collectionRevision).toBe(admittedRevision);

      await grants(true);
      const beforeRead = allRequests();
      const pendingRead = invoke(['ticket', 'create', '--title', 'Revoked during lookup', '--cwd', probe.cwd, '--json']);
      try {
        await withTimeout(probe.entered, guardMs, () => 'The admitted lookup did not reach the real worker Git callback');
        expect(pendingRead.exited).toBe(false);
        expect(probe.calls).toBe(1);
        await grants(false);
        await deniedAtContext('Denied after revocation');
        await grants(true);
      } finally { probe.release(); }
      const readRevoked = await pendingRead.result();
      expect(readRevoked).toMatchObject({ code: 3, stdout: '' });
      expect(readRevoked.stderr).toContain('CLI_CONTROLLER_UNAVAILABLE');
      expect(readRevoked.stderr).not.toContain('Save not confirmed');
      expect(allRequests()).toBe(beforeRead);
      expect(probe.calls).toBe(1);
      expect((await tickets()).collectionRevision).toBe(admittedRevision);

      const beforeLoss = allRequests();
      const responseCount = bulk.controller.large;
      const sentResponses = bulk.controller.sentLarge;
      const afterIndex = client.markEvents();
      bulk.controller.hold();
      const committed = invoke(create('Committed with lost reply'));
      let beforeDisconnect: number;
      try {
        await client.waitForEvent((event): event is TicketsInvalidatedMessage => event.type === 'tickets-invalidated'
          && event.revision === admittedRevision + 1, 'durable ticket invalidation', { afterIndex });
        const rows = (await tickets()).items;
        expect(rows.map(item => item.title).sort()).toEqual(['Committed with lost reply', 'Granted ticket']);
        expect(rows.find(item => item.title === 'Committed with lost reply')?.createdBy).toMatchObject({ kind: 'executor', executorId: id });
        await bulk.controller.waitForLarge(responseCount + 1);
        expect(bulk.controller.sentLarge).toBe(sentResponses);
        expect(committed.exited).toBe(false);
      } finally {
        beforeDisconnect = client.markEvents();
        bulk.disconnect();
      }
      const uncertain = await committed.result();
      expect(uncertain).toMatchObject({ code: 3, stdout: '' });
      expect(uncertain.stderr).toContain('Save not confirmed');
      expect(uncertain.stderr).not.toContain('CLI_ACCESS_DENIED');
      await waitForBulk(client, id, beforeDisconnect);
      expect((await invoke(['chats', '--json']).result()).code).toBe(0);
      expect(wire.links.length).toBeGreaterThan(2);
      expect(allRequests()).toBe(beforeLoss + 1);
      expect((await tickets()).collectionRevision).toBe(admittedRevision + 1);
      console.log(`${backend}: zero default-off and revoked dispatches; one pre-dispatch denial/no write, one real revoked read callback/no write, one committed write with lost reply/no resend`);
    } finally {
      probe?.close();
      try { await Promise.all(commands.map(command => command.stop())); }
      finally {
        try { await browser?.close(); }
        finally {
          try { await Promise.all([worker?.stop(), controller?.stop()]); }
          finally { try { await wire?.close(); } finally { await rm(root, { recursive: true, force: true }); } }
        }
      }
    }
  }, 75_000);
}
