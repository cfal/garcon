import { expect, test } from 'bun:test';
import { spawn, type IPty } from 'bun-pty';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { TerminalCreateResponse, TerminalListResponse, TerminalStreamServerMessage } from '../../../common/terminal.js';
import type { PrimaryWsServerMessage } from '../../../common/ws-protocol.js';
import { tcpLinkProxy } from '../../../server/remote/__tests__/tcp-link-proxy.js';
import { ExecutorRpc } from '../../../server/remote/transport/rpc.js';
import { SessionTransport } from '../../../server/remote/transport/session-transport.js';
import { TerminalRpcServer } from '../../../server/remote/server/terminal-rpc-server.js';
import { TerminalRuntime } from '../../../server/runtime/terminals/runtime.js';
import { withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

test('real PTY keeps draining and records exit after reliable transport saturation', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'garcon-terminal-pressure-'));
  const authority = { key: 'synthetic-user', expiresAtMs: null };
  const exited = Promise.withResolvers<number>();
  let pty!: IPty;
  const runtime = new TerminalRuntime({ projectBasePath: directory, spawnPty: (_shell, _args, options) => {
    pty = spawn('/bin/sh', ['-c', [
      'stty -echo',
      'IFS= read -r first',
      "printf 'pressure\\n'",
      'IFS= read -r second',
      "printf 'drained-after-pressure\\n'",
      'exit 7',
    ].join('\n')], { ...options, env: { PATH: process.env.PATH ?? '/usr/bin:/bin', HOME: directory, TERM: 'xterm-256color' } });
    pty.onExit(({ exitCode }) => exited.resolve(exitCode));
    return pty;
  } });
  const service = runtime.service('local');
  const retired = Promise.withResolvers<Error>();
  let writable = true;
  const transport = new SessionTransport('session', 'runtime', error => retired.resolve(error), { maxQueuedFrames: 4 });
  transport.attach({ send() {}, close() {}, canSend: () => writable });
  const worker = new TerminalRpcServer(service, new ExecutorRpc(transport));
  try {
    const inventory = await service.list(authority);
    const { terminal } = await service.create(authority, {
      expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'create', requestedInitialWorkingDirectory: null,
    });
    await worker.handle({ method: 'terminals.attach', request: {
      authority, attachmentId: 'attachment', attachmentEpoch: inventory.attachmentEpoch,
      type: 'terminal-attach', terminalId: terminal.terminalId, clientId: 'browser', intent: 'restore', afterSequence: 0,
    } });
    writable = false;
    while (transport.channel.queuedFrames < 4) transport.send('reliable traffic');
    pty.write('\n');
    await withTimeout(retired.promise, 5_000, () => 'Terminal output did not exhaust reliable capacity');
    expect(transport.connected).toBe(false);
    expect((await service.list(authority)).terminals[0]?.attachmentStatus).toBe('detached');

    service.dispose();
    pty.write('\n');
    expect(await withTimeout(exited.promise, 5_000, () => 'PTY stopped processing output or exit')).toBe(7);
    const replacement = runtime.service('local');
    try {
      const after = await replacement.list(authority);
      expect(after.terminalRuntimeId).toBe(inventory.terminalRuntimeId);
      expect(after.terminals[0]).toMatchObject({ terminalId: terminal.terminalId, processStatus: 'exited', exitCode: 7 });
      const messages: TerminalStreamServerMessage[] = [];
      await replacement.attach(authority, {
        connectionId: 'replacement', ownedTerminalIds: new Set(), sendTerminalMessage: message => { messages.push(message); },
      }, {
        type: 'terminal-attach', terminalId: terminal.terminalId, attachmentEpoch: after.attachmentEpoch,
        clientId: 'browser', intent: 'restore', afterSequence: 0,
      });
      const replay = messages.find(message => message.type === 'terminal-attached')?.replay.map(chunk => chunk.data).join('');
      expect(replay).toContain('pressure');
      expect(replay).toContain('drained-after-pressure');
    } finally { replacement.dispose(); }
  } finally {
    worker.disconnect(); transport.close(); service.dispose(); runtime.shutdown();
    await rm(directory, { recursive: true, force: true });
  }
}, 15_000);

for (const backend of remoteBackendsForTrace()) {
  test(`a writable terminal link drains a burst but a stopped reader still detaches (${backend})`, async () => {
    let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
    try {
      await withIntegrationFixture('terminal-burst', async ({ client, executionDirs }) => {
        const project = executionDirs.project;
        const executorId = client.executorId;
        const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
        const { terminal: { terminalId } } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
          executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'terminal-burst',
          requestedInitialWorkingDirectory: project,
        });
        const attachmentId = crypto.randomUUID();
        const fromTerminal = <K extends TerminalStreamServerMessage['type']>(message: PrimaryWsServerMessage, type: K):
          message is Extract<TerminalStreamServerMessage, { type: K }> =>
          message.type === type && 'attachmentId' in message && message.attachmentId === attachmentId;
        client.sendTerminal({ type: 'terminal-attach', terminalId, attachmentId, attachmentEpoch: inventory.attachmentEpoch,
          clientId: 'terminal-burst', intent: 'restore', afterSequence: 0 });
        await client.waitForEvent((message): message is Extract<TerminalStreamServerMessage, { type: 'terminal-attached' }> =>
          fromTerminal(message, 'terminal-attached'), 'terminal attached');
        const input = (data: string) => client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId, data });
        const waitForOutput = async (afterIndex: number, marker: string) => {
          let tail = '';
          let lastSequence: number | undefined;
          const chunks: string[] = [];
          const event = await client.waitForEvent((message): message is Extract<TerminalStreamServerMessage, { type: 'terminal-output' | 'terminal-error' }> => {
            if (fromTerminal(message, 'terminal-error')) return true;
            if (!fromTerminal(message, 'terminal-output')) return false;
            if (message.sequence !== lastSequence) {
              if (lastSequence !== undefined) expect(message.sequence).toBe(lastSequence + 1);
              lastSequence = message.sequence;
              chunks.push(message.data);
              tail = (tail + message.data).slice(-marker.length);
            }
            return tail === marker;
          }, marker, { afterIndex });
          return { event, chunks };
        };
        let cursor = client.markEvents();
        input("stty -echo; PS1=; PS2=; printf '\\122EADY'\r");
        expect((await waitForOutput(cursor, 'READY')).event.type).toBe('terminal-output');

        // JSON escaping makes this brief burst exceed the socket budget even before framing.
        const data = '\x01'.repeat(256 * 1024);
        await Bun.write(join(project, 'burst'), data);
        for (let burst = 0; burst < 4; burst++) {
          cursor = client.markEvents();
          input("cat burst; printf '\\104ONE'\r");
          const { event, chunks } = await waitForOutput(cursor, 'DONE');
          expect(event.type).toBe('terminal-output');
          expect(chunks.join('') === data + 'DONE').toBe(true);
        }

        cursor = client.markEvents();
        input("printf '\\127AIT'; while [ ! -f go ]; do sleep 0.01; done; head -c 16777216 /dev/zero | tr '\\000' x; : > done\r");
        expect((await waitForOutput(cursor, 'WAIT')).event.type).toBe('terminal-output');
        const connection = proxy!.capture(1);
        connection.hold(backend === 'remote-controller-dials' ? 'fromTarget' : 'toTarget');
        cursor = client.markEvents();
        try {
          await Bun.write(join(project, 'go'), '');
          const done = Bun.file(join(project, 'done'));
          const deadline = Date.now() + 5_000;
          while (!await done.exists() && Date.now() < deadline) await Bun.sleep(10);
          expect(await done.exists()).toBe(true);
        } finally { connection.restore(); }
        const { event } = await waitForOutput(cursor, 'NO_COMPLETION_MARKER');
        expect(event).toMatchObject({
          type: 'terminal-error', code: 'terminal-backpressure', message: 'Terminal output detached; reattach to resume.',
        });
        await client.ping();
      }, {
        executionBackend: backend, projectRoots: 'separate',
        serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' },
        interceptExecutorConnection: async (url) => { proxy = await tcpLinkProxy(url); return proxy.url; },
      });
    } finally { await proxy?.close(); }
  }, 30_000);
}
