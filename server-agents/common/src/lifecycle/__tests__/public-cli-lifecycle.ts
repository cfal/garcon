import { expect, spyOn, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AgentRuntimeEvent, AgentRuntimeOperation } from '../../execution/runtime-events.js';
import { DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS } from '../../shared/idle-session-purger.js';

interface Request {
  chatId: string;
  projectPath: string;
  command: string;
  model: string;
  permissionMode: 'default';
  thinkingMode: 'none';
  operation: AgentRuntimeOperation;
  onSessionActivated?: (session: { agentSessionId: string; nativePath: string | null }) => void;
}

interface Runtime {
  startSession(request: Request): Promise<{ agentSessionId: string }>;
  runTurn(request: Request & { agentSessionId: string }): Promise<void>;
  releaseSession(chatId: string, id: string): void;
  getRunningSessions(): readonly { id: string }[];
  startPurgeTimer(): void;
  shutdown(): void;
}

async function marker(root: string, name: string): Promise<void> {
  const deadline = performance.now() + 3_000;
  while (!await Bun.file(join(root, name)).exists()) {
    if (performance.now() >= deadline) throw new Error(`Missing fixture marker: ${name}`);
    await Bun.sleep(5);
  }
}

function startPurgeClock(runtime: Runtime): () => void {
  const timer = spyOn(globalThis, 'setInterval');
  try {
    runtime.startPurgeTimer();
    const calls = timer.mock.calls.filter(([, delay]) => delay === DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS);
    expect(calls).toHaveLength(1);
    const tick = calls[0]![0];
    if (typeof tick !== 'function') throw new Error('Idle purge timer has no callback');
    return () => { tick(); };
  } finally {
    timer.mockRestore();
  }
}

export function publicCliLifecycle(
  fixture: URL,
  peerId: string,
  create: (binary: string, root: string) => Runtime,
  homeVariable?: string,
): void {
  test('public lifecycle purges idle sources and shuts down the live peer', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-cli-lifecycle-'));
    const binary = join(root, 'synthetic-cli.ts');
    const runtime = create(binary, root);
    const previousHome = homeVariable ? process.env[homeVariable] : undefined;
    const clock = spyOn(Date, 'now').mockReturnValue(0);
    const ended = Promise.withResolvers<void>();
    const published = Promise.withResolvers<void>();
    const request = (chatId: string, command: string, publish: (event: AgentRuntimeEvent) => void = () => {}): Request => ({
      chatId, command, projectPath: root, model: '', permissionMode: 'default', thinkingMode: 'none',
      operation: { runId: command, publish },
    });
    const activations: string[] = [];
    let peer: Promise<void> | undefined;
    try {
      if (homeVariable) process.env[homeVariable] = root;
      await writeFile(binary, await Bun.file(fixture).bytes(), { mode: 0o700 });
      const { agentSessionId } = await runtime.startSession({
        ...request('owner-chat', 'release-idle', event => {
          if (event.type === 'run-ended') ended.resolve();
        }),
        onSessionActivated: session => { activations.push(session.agentSessionId); },
      });
      await ended.promise;
      expect(activations).toEqual([agentSessionId]);
      peer = runtime.runTurn({
        ...request('peer-chat', 'release-peer', event => {
          if (event.type === 'rows' && event.rows.some(({ message }) =>
            message.type === 'assistant-message' && message.content === 'live peer output')) published.resolve();
        }),
        agentSessionId: peerId,
      });
      await marker(root, `ready-${peerId}`);
      const reuse = (chatId: string) => runtime.runTurn({ ...request(chatId, 'fence-next'), agentSessionId });
      const tick = startPurgeClock(runtime);
      clock.mockReturnValue(DEFAULT_IDLE_SESSION_MAX_AGE_MS - 1);
      tick();
      await expect(reuse('replacement-chat')).rejects.toThrow('Chat ID mismatch');
      clock.mockReturnValue(DEFAULT_IDLE_SESSION_MAX_AGE_MS);
      tick();

      await marker(root, `retired-${agentSessionId}`);
      await reuse('replacement-chat');
      await marker(root, 'next-ready');
      runtime.releaseSession('owner-chat', agentSessionId);
      await expect(reuse('owner-chat')).rejects.toThrow('Chat ID mismatch');
      expect(runtime.getRunningSessions().map(session => session.id)).toEqual([peerId]);
      expect(await Bun.file(join(root, `retired-${peerId}`)).exists()).toBe(false);
      await Bun.write(join(root, `peer-output-${peerId}`), '');
      await published.promise;
      runtime.shutdown();
      await marker(root, `retired-${peerId}`);
      await peer;
      expect(runtime.getRunningSessions()).toEqual([]);
    } finally {
      runtime.shutdown();
      clock.mockRestore();
      await peer?.catch(() => {});
      if (homeVariable) {
        if (previousHome === undefined) delete process.env[homeVariable];
        else process.env[homeVariable] = previousHome;
      }
      await rm(root, { recursive: true, force: true });
    }
  }, 12_000);
}
