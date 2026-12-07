import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { readdir, readFile, realpath, stat, writeFile } from 'node:fs/promises';
import { dirname, join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import { CodexAppServerClient } from '../../../legacy/server-agents/codex/src/agents/codex/app-server/client.js';
import type { ThreadForkResponse } from '../../../legacy/server-agents/codex/src/agents/codex/app-server/protocol.js';
import { shellQuote } from '../../../legacy/cli/shell-quote.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { CODEX_BINARY } from '../../support/pinned-agent-binaries.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

const FORWARDER = fileURLToPath(new URL('../../support/scripted-codex-fork-forwarder.ts', import.meta.url));
const SEED_PROMPT = 'seed the synthetic conversation';
const SETTLED_REPLY = 'synthetic settled reply';
const PENDING_PROMPT = 'append the next reply';
const COMMAND = 'printf synthetic';
const PENDING_REPLY = 'synthetic pending rollout reply';
const AT_LOCK_TIMEOUT_MS = 4_000;

interface ForkFrame {
  id: string | number;
  method: 'thread/fork';
  params: Record<string, unknown>;
}

interface ProjectionRace {
  forks: ThreadForkResponse[];
  sourcePrefix: Buffer<ArrayBuffer>;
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
): Promise<ProjectionRace> {
  const db = new Database(databasePath);
  const checkpoint = db.query<{ offset: number }, [string]>(
    'SELECT next_rollout_byte_offset AS offset FROM thread_history_projection_state WHERE thread_id = ?',
  );
  let replyEnd: number;
  let sourcePrefix: Buffer<ArrayBuffer>;
  let outcomes: Promise<PromiseSettledResult<ThreadForkResponse>[]> | undefined;
  try {
    const traceOffsets = await Promise.all(readers.map(async ({ trace }) => (await stat(trace)).size));
    db.exec('BEGIN IMMEDIATE');
    try {
      const start = checkpoint.get(threadId)?.offset;
      if (start === undefined) throw new Error('Expected a checkpoint for the settled turn.');
      releaseReply();
      replyEnd = await observe('new canonical rollout suffix', async () => {
        const prefix = await completeRolloutPrefix(rollout);
        return prefix.subarray(start).includes(PENDING_REPLY) ? prefix.length : undefined;
      });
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
      sourcePrefix = await completeRolloutPrefix(rollout);
    } finally {
      db.exec('ROLLBACK');
    }
    const results = await outcomes;
    expect(checkpoint.get(threadId)?.offset).toBeGreaterThanOrEqual(replyEnd);
    const forks = results.map(result => {
      if (result.status === 'rejected') throw result.reason;
      return result.value;
    });
    return { forks, sourcePrefix };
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
    env.model.scriptTurn([codexExecCommandCall('synthetic_tool', COMMAND)]);
    const held = env.model.scriptHeldTurn([codexAssistantMessage(PENDING_REPLY)]);
    let codexHome = '';
    let relaySocket = '';
    try {
      await withIntegrationFixture('codex-scripted-fork-projection-race', async fixture => {
        const sourceChatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const seed = await fixture.client.startChat(liveCodexStartRequest({
          chatId: sourceChatId, projectPath: fixture.dirs.project,
          command: SEED_PROMPT, permissionMode: 'bypassPermissions',
        }));
        expect((await fixture.client.waitForTurnTerminal(sourceChatId, seed.turnId, { afterIndex: cursor })).type)
          .toBe('agent-run-finished');
        const { agentSessionId: threadId, nativeSession } = await waitForPersistedNativeSession({
          chatId: sourceChatId, directories: fixture.dirs, agentId: 'codex',
        });
        const rollout = nativeSession?.value.path;
        if (!threadId || typeof rollout !== 'string') throw new Error('Expected a persisted rollout.');
        const settledPrefix = await completeRolloutPrefix(rollout);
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
        let race: Promise<ProjectionRace> | undefined;
        try {
          await Promise.all(readers.map(({ client }) => client.listThreadTurns({
            threadId, itemsView: 'notLoaded', sortDirection: 'asc',
          })));
          const file = (await readdir(codexHome)).find(name => /^thread_history.*\.sqlite$/.test(name));
          if (!file) throw new Error('Expected a Codex thread history database.');
          const databasePath = join(codexHome, file);
          const runCursor = fixture.client.markEvents();
          const running = await fixture.client.runChat(liveCodexRunRequest({
            chatId: sourceChatId, command: PENDING_PROMPT, permissionMode: 'bypassPermissions',
          }));
          await held.requested;
          await observe('completed command in native history', async () => {
            const { data } = await readers[0]!.client.listThreadItems({ threadId, sortDirection: 'asc', limit: 100 });
            return data.find(({ item }) => item.type === 'commandExecution' && item.command.includes(COMMAND)
              && item.exitCode === 0 && item.aggregatedOutput === 'synthetic');
          });
          let races = 0;
          relay = Bun.serve({
            unix: relaySocket,
            error: error => new Response(String(error), { status: 500 }),
            async fetch(request) {
              this.timeout(request, 30);
              const frame = await request.json() as ForkFrame;
              if (++races !== 1 || frame.method !== 'thread/fork' || frame.params.threadId !== threadId
                || (typeof frame.params.lastTurnId === 'string') !== point) {
                throw new Error('Unexpected Codex fork request.');
              }
              race = raceProjectors(frame, readers, databasePath, threadId, rollout, held.release);
              const { forks } = await race;
              return Response.json({ id: frame.id, result: forks[0] });
            },
          });
          const chatId = fixture.newChatId();
          await fixture.client.forkChat({
            sourceChatId, chatId, ...(point
              ? { upToOrdinal: anchor.ordinal, transcriptViewId: page.transcriptViewId }
              : { allowHandoffFork: true }),
          });
          expect(races).toBe(1);
          if (!race) throw new Error('Garcon did not request a provider fork.');
          const { forks, sourcePrefix } = await race;
          expect(sourcePrefix.subarray(0, settledPrefix.length)).toEqual(settledPrefix);
          const child = await waitForPersistedNativeSession({
            chatId, directories: fixture.dirs, agentId: 'codex',
          });
          expect(child.agentSessionId).toBe(forks[0]!.thread.id);
          expect(child.nativeSession?.value.path).toBe(forks[0]!.thread.path);
          expect(new Set([threadId, ...forks.map(fork => fork.thread.id)]).size).toBe(3);
          const sessionRoot = await realpath(join(codexHome, 'sessions'));
          const paths = await Promise.all(forks.map(async ({ thread }) => {
            if (!thread.path) throw new Error('Expected a materialized child rollout.');
            const path = await realpath(thread.path);
            expect(path.startsWith(sessionRoot + sep)).toBe(true);
            const [header] = (await readFile(path, 'utf8')).split('\n', 1);
            expect(JSON.parse(header!)).toMatchObject({ type: 'session_meta', payload: { id: thread.id } });
            return path;
          }));
          expect(new Set([await realpath(rollout), ...paths]).size).toBe(3);

          const sourceTurns = [
            [['user', SEED_PROMPT], ['assistant', SETTLED_REPLY]],
            [['user', PENDING_PROMPT], ['command', COMMAND], ['result', 'synthetic'], ['assistant', PENDING_REPLY]],
          ];
          const expected = point ? sourceTurns.slice(0, 1) : sourceTurns;
          expect(chatContent((await fixture.client.getMessages(chatId)).messages)).toEqual(expected.flat());
          for (const [index, { thread }] of forks.entries()) {
            expect(thread.forkedFromId).toBe(threadId);
            await expectNativeContent(readers[index]!.client, thread.id, expected);
          }
          expect((await fixture.client.waitForTurnTerminal(sourceChatId, running.turnId, { afterIndex: runCursor })).type)
            .toBe('agent-run-finished');
          await expectNativeContent(readers[0]!.client, threadId, sourceTurns);
          const source = await waitForPersistedNativeSession({
            chatId: sourceChatId, directories: fixture.dirs, agentId: 'codex',
          });
          expect(source.agentSessionId).toBe(threadId);
          expect(source.nativeSession?.value.path).toBe(rollout);
          expect((await readFile(rollout)).subarray(0, sourcePrefix.length)).toEqual(sourcePrefix);
          env.model.assertSettled();
        } finally {
          held.release();
          await relay?.stop(true);
          await race?.catch(() => undefined);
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

async function completeRolloutPrefix(path: string): Promise<Buffer<ArrayBuffer>> {
  const bytes = await readFile(path);
  return bytes.subarray(0, bytes.lastIndexOf(0x0a) + 1);
}

function chatContent(messages: readonly TranscriptMessage[]): unknown[][] {
  return messages.flatMap(({ message }) => {
    switch (message.type) {
      case 'user-message': return [['user', message.content]];
      case 'assistant-message': return [['assistant', message.content]];
      case 'bash-tool-use': return [['command', message.command]];
      case 'tool-result': return [['result', message.content.raw]];
      default: return [];
    }
  });
}

async function expectNativeContent(client: CodexAppServerClient, threadId: string, expected: string[][][]): Promise<void> {
  const turns = await client.listThreadTurns({ threadId, limit: 10, sortDirection: 'asc', itemsView: 'notLoaded' });
  expect(turns.nextCursor).toBeNull();
  expect(turns.data).toHaveLength(expected.length);
  const page = await client.listThreadItems({ threadId, limit: 100, sortDirection: 'asc' });
  expect(page.nextCursor).toBeNull();
  expect([...new Set(page.data.map(({ turnId }) => turnId))]).toEqual(turns.data.map(({ id }) => id));
  expect(new Set(page.data.map(({ turnId, item }) => `${turnId}:${item.id}`)).size).toBe(page.data.length);
  const content = page.data.flatMap(({ turnId, item }) => {
    const turn = turns.data.findIndex(({ id }) => id === turnId);
    switch (item.type) {
      case 'userMessage': return [[turn, 'user', item.content.map(input => input.type === 'text' ? input.text : input).join('')]];
      case 'agentMessage': return [[turn, 'assistant', item.text]];
      case 'commandExecution':
        expect(item.command).toContain(COMMAND);
        expect(item.exitCode).toBe(0);
        return [[turn, 'command', COMMAND], [turn, 'result', item.aggregatedOutput]];
      default: return [];
    }
  });
  expect(content).toEqual(expected.flatMap((rows, turn) => rows.map(row => [turn, ...row])));
}
