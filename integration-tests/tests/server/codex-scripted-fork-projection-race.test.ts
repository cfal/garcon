import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { readdir, readFile, stat, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { CodexAppServerClient } from '../../../legacy/server-agents/codex/src/agents/codex/app-server/client.js';
import type { ThreadForkResponse } from '../../../legacy/server-agents/codex/src/agents/codex/app-server/protocol.js';
import { shellQuote } from '../../../legacy/cli/shell-quote.js';
import { assistantContents } from '../../support/chat-assertions.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { CODEX_BINARY } from '../../support/pinned-agent-binaries.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

const FORWARDER = fileURLToPath(new URL('../../support/scripted-codex-fork-forwarder.ts', import.meta.url));
const SETTLED_REPLY = 'synthetic settled reply';
const PENDING_REPLY = 'synthetic pending rollout reply';
const AT_LOCK_TIMEOUT_MS = 4_000;

interface ForkFrame {
  id: string | number;
  method: 'thread/fork';
  params: Record<string, unknown>;
}

async function observe<T>(name: string, sample: () => Promise<T | undefined>): Promise<T> {
  const deadline = performance.now() + AT_LOCK_TIMEOUT_MS;
  do {
    const value = await sample();
    if (value !== undefined) return value;
    await Bun.sleep(10);
  } while (performance.now() < deadline);
  throw new Error(`Did not observe ${name}`);
}

async function raceProjectors(
  frame: ForkFrame,
  readers: readonly { client: CodexAppServerClient; trace: string }[],
  databasePath: string,
  threadId: string,
  rollout: string,
  releaseReply: () => void,
): Promise<ThreadForkResponse[]> {
  const db = new Database(databasePath);
  const checkpoint = db.query<{ offset: number }, [string]>(
    'SELECT next_rollout_byte_offset AS offset FROM thread_history_projection_state WHERE thread_id = ?',
  );
  let start: number;
  let outcomes: Promise<PromiseSettledResult<ThreadForkResponse>[]> | undefined;
  try {
    const traceOffsets = await Promise.all(readers.map(async ({ trace }) => (await stat(trace)).size));
    db.exec('BEGIN IMMEDIATE');
    try {
      const initialOffset = checkpoint.get(threadId)?.offset;
      if (initialOffset === undefined) throw new Error('Expected a checkpoint for the settled turn.');
      start = initialOffset;
      releaseReply();
      const appended = await observe('new canonical rollout suffix', async () => {
        const bytes = await readFile(rollout);
        return bytes.subarray(start).includes(PENDING_REPLY) ? bytes.length : undefined;
      });
      expect(appended).toBeGreaterThan(start);
      expect(checkpoint.get(threadId)?.offset).toBe(start);

      outcomes = Promise.allSettled(
        readers.map(({ client }) => client.request<ThreadForkResponse>(frame.method, frame.params, 12_000)),
      );
      // An attempted WAL writer lock proves each real reader has already read the old
      // checkpoint. Releasing after a sleep would not ensure they read the same suffix.
      await Promise.all(readers.map(({ trace }, index) => observe(`reader ${index} at the WAL writer lock`, async () => {
        const lines = (await readFile(trace)).subarray(traceOffsets[index]).toString().split('\n');
        return lines.find(line => line.includes(`${databasePath}-shm`) && line.includes('F_SETLK')
          && line.includes('l_type=F_WRLCK') && line.includes('l_start=120') && line.includes('EAGAIN'));
      })));
    } finally {
      db.exec('ROLLBACK');
    }
    const results = await outcomes;
    expect(checkpoint.get(threadId)?.offset).toBeGreaterThan(start);
    return results.map(result => {
      if (result.status === 'rejected') throw result.reason;
      return result.value;
    });
  } finally {
    db.close();
    await outcomes;
  }
}

for (const point of [false, true]) {
  test.skipIf(process.platform !== 'linux')(`pinned Codex projects an overlapping suffix once during a ${point ? 'point' : 'whole'} fork`, async () => {
    const strace = Bun.which('strace');
    if (!strace) throw new Error('The Linux Codex projection race test requires strace.');
    const env = await startScriptedCodexTestEnvironment();
    const serverEnvironment = { ...env.serverEnvironment };
    env.model.scriptTurn([codexAssistantMessage(SETTLED_REPLY)]);
    env.model.scriptTurn([codexExecCommandCall('synthetic_tool', 'printf synthetic')]);
    const held = env.model.scriptHeldTurn([codexAssistantMessage(PENDING_REPLY)]);
    let codexHome = '';
    let relaySocket = '';
    try {
      await withIntegrationFixture('codex-scripted-fork-projection-race', async fixture => {
        const sourceChatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const seed = await fixture.client.startChat(liveCodexStartRequest({
          chatId: sourceChatId, projectPath: fixture.dirs.project,
          command: 'seed the synthetic conversation', permissionMode: 'bypassPermissions',
        }));
        expect((await fixture.client.waitForTurnTerminal(sourceChatId, seed.turnId, { afterIndex: cursor })).type)
          .toBe('agent-run-finished');
        const { agentSessionId: threadId, nativeSession } = await waitForPersistedNativeSession({
          chatId: sourceChatId, directories: fixture.dirs, agentId: 'codex',
        });
        const rollout = nativeSession?.value.path;
        if (!threadId || typeof rollout !== 'string') throw new Error('Expected a persisted rollout.');
        const sourcePrefix = await readFile(rollout);
        const page = await fixture.client.getMessages(sourceChatId);
        const anchor = page.messages.find(row => row.message.type === 'assistant-message');
        if (!anchor) throw new Error('Expected a settled assistant row for the point fork.');

        const readers = [0, 1].map(index => {
          const trace = join(fixture.dirs.root, `codex-reader-${index}.strace`);
          return {
            trace,
            client: new CodexAppServerClient({
              env: { ...env.serverEnvironment, HOME: dirname(codexHome), CODEX_HOME: codexHome },
              resolveCommand: async () => CODEX_BINARY,
              spawn: (command, args, options) => Bun.spawn({
                cmd: [strace, '-qq', '-f', '--kill-on-exit', '-yy', '-e', 'trace=fcntl', '-o', trace, command, ...args],
                env: options.env, stdin: 'pipe', stdout: 'pipe', stderr: 'pipe',
              }),
            }),
          };
        });
        let relay: Bun.Server<undefined> | undefined;
        let providerForks: Promise<ThreadForkResponse[]> | undefined;
        try {
          await Promise.all(readers.map(({ client }) => client.listThreadTurns({
            threadId, itemsView: 'notLoaded', sortDirection: 'asc',
          })));
          const file = (await readdir(codexHome)).find(name => /^thread_history.*\.sqlite$/.test(name));
          if (!file) throw new Error('Expected a Codex thread history database.');
          const databasePath = join(codexHome, file);
          const runCursor = fixture.client.markEvents();
          const running = await fixture.client.runChat(liveCodexRunRequest({
            chatId: sourceChatId, command: 'append the next reply', permissionMode: 'bypassPermissions',
          }));
          await held.requested;
          let races = 0;
          relay = Bun.serve({
            unix: relaySocket,
            error: error => new Response(String(error), { status: 500 }),
            async fetch(request) {
              const frame = await request.json() as ForkFrame;
              if (++races !== 1 || frame.method !== 'thread/fork' || frame.params.threadId !== threadId
                || (typeof frame.params.lastTurnId === 'string') !== point) {
                throw new Error('Unexpected Codex fork request.');
              }
              providerForks = raceProjectors(frame, readers, databasePath, threadId, rollout, held.release);
              const [result] = await providerForks;
              return Response.json({ id: frame.id, result });
            },
          });
          const chatId = fixture.newChatId();
          await fixture.client.forkChat({
            sourceChatId, chatId, ...(point
              ? { upToOrdinal: anchor.ordinal, transcriptViewId: page.transcriptViewId }
              : { allowHandoffFork: true }),
          });
          expect(races).toBe(1);
          if (!providerForks) throw new Error('Garcon did not request a provider fork.');
          const forks = await providerForks;
          const child = await waitForPersistedNativeSession({
            chatId, directories: fixture.dirs, agentId: 'codex',
          });
          expect(child.agentSessionId).toBe(forks[0]!.thread.id);
          expect(new Set([threadId, ...forks.map(fork => fork.thread.id)]).size).toBe(3);

          const sourceAnswers = [SETTLED_REPLY, PENDING_REPLY];
          const expected = point ? [SETTLED_REPLY] : sourceAnswers;
          expect(assistantContents((await fixture.client.getMessages(chatId)).messages)).toEqual(expected);
          for (const [index, { thread }] of forks.entries()) {
            expect(thread.forkedFromId).toBe(threadId);
            await expectNativeAnswers(readers[index]!.client, thread.id, expected);
          }
          expect((await fixture.client.waitForTurnTerminal(sourceChatId, running.turnId, { afterIndex: runCursor })).type)
            .toBe('agent-run-finished');
          await expectNativeAnswers(readers[0]!.client, threadId, sourceAnswers);
          expect((await readFile(rollout)).subarray(0, sourcePrefix.length)).toEqual(sourcePrefix);
          env.model.assertSettled();
        } finally {
          held.release();
          await relay?.stop(true);
          await providerForks?.catch(() => undefined);
          await Promise.all(readers.map(({ client }) => client.shutdown()));
        }
      }, {
        serverEnvironment,
        async prepareWorkspace(dirs) {
          await env.prepareWorkspace(dirs);
          codexHome = join(dirs.home, '.codex');
          relaySocket = join(dirs.root, 'codex-fork.sock');
          const wrapper = join(dirs.root, 'codex-fork-wrapper');
          await writeFile(wrapper, `#!/bin/sh
for arg; do
  if [ "$arg" = app-server ]; then
    exec ${shellQuote(process.execPath)} ${shellQuote(FORWARDER)} ${shellQuote(relaySocket)} ${shellQuote(CODEX_BINARY)} "$@"
  fi
done
exec ${shellQuote(CODEX_BINARY)} "$@"
`, { mode: 0o700 });
          serverEnvironment.GARCON_CODEX_CLI = wrapper;
        },
      });
    } finally {
      held.release();
      await env.dispose();
    }
  }, 60_000);
}

async function expectNativeAnswers(client: CodexAppServerClient, threadId: string, expected: string[]): Promise<void> {
  const page = await client.listThreadItems({ threadId, limit: 100, sortDirection: 'asc' });
  expect(page.nextCursor).toBeNull();
  expect(new Set(page.data.map(({ turnId, item }) => `${turnId}:${item.id}`)).size).toBe(page.data.length);
  expect(page.data.flatMap(({ item }) => item.type === 'agentMessage' ? [item.text] : [])).toEqual(expected);
}
