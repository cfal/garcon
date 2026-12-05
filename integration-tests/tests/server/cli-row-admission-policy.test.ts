import { expect, test } from 'bun:test';
import { parseAddChatRowResponse, type AddChatRowRequest } from '../../../contract/chat-row-contracts.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { cliRuntime, runCli, withCliFixture } from '../../support/cli-fixture.js';
import type { ExecutionBackend } from '../../support/execution-backend.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { assertSocketCliRowSuffix, readPublicationLedger, type PublicationWrite } from '../../support/ledger-publication-witness.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import { openCodeNativeSession, scriptedOpenCodeStartRequest, startScriptedOpenCodeTestEnvironment } from '../../support/scripted-opencode.js';

const path = '/api/v1/chats/rows';
const block = 'x'.repeat(64 * 1024);

function row(chatId: string, viewId: string, id: string, content: string, title?: string): AddChatRowRequest {
  return { chatId, transcriptViewId: viewId, clientRequestId: `request-${id}`, clientMessageId: id,
    presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded', content, ...(title ? { title } : {}) };
}

function post(client: GarconTestClient, input: AddChatRowRequest) {
  return client.fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(input) });
}

async function readWrite(request: AddChatRowRequest, response: Response): Promise<PublicationWrite> {
  expect(response.status).toBe(200);
  const receipt = parseAddChatRowResponse(await response.json());
  if (!receipt) throw new Error(`Missing receipt for ${request.clientRequestId}`);
  return { request, receipt };
}

async function readThroughRowSentinel(browser: GarconTestClient, sentinel: PublicationWrite, cursor: number, label: string) {
  const observed = await browser.waitForEvent((event): event is ChatMessagesMessage => event.type === 'chat-messages'
    && event.chatId === sentinel.request.chatId && event.transcriptViewId === sentinel.request.transcriptViewId
    && event.lastOrdinal === sentinel.receipt.ordinal, label, { afterIndex: cursor });
  const events = browser.eventsSince(cursor);
  const end = events.indexOf(observed);
  if (end < 0) throw new Error(`Missing observed ${label} from the socket history`);
  return events.slice(0, end + 1);
}

test('CLI row rejects nonmatching view and invalid correlation IDs without writing', async () => {
  await withCliFixture('row-identifiers', async f => {
    const { client, dirs } = f;
    const chatId = f.newChatId();
    const { turnId } = await client.startDirectChat({
      chatId, content: 'Identifier limit fixture', agent: f.directAgents.openAi, projectPath: f.executionDirs.project,
    });
    await client.waitForTurnTerminal(chatId, turnId);
    const baseline = readPublicationLedger(dirs.workspace, chatId);
    const input = row(chatId, baseline.viewId, 'id-limits', 'Synthetic row');
    for (const transcriptViewId of ['nonmatching-view', 'x'.repeat(512)]) {
      const response = await post(client, { ...input, transcriptViewId });
      expect(response.status).toBe(409);
      expect(await response.json()).toMatchObject({ errorCode: 'STALE_TRANSCRIPT_VIEW', retryable: false });
    }
    for (const field of ['clientRequestId', 'clientMessageId'] as const) {
      const response = await post(client, { ...input, [field]: '\u00e9'.repeat(128) + 'x' });
      expect(response.status).toBe(400);
      expect(await response.json()).toMatchObject({ errorCode: 'VALIDATION_FAILED', retryable: false });
    }
    expect(readPublicationLedger(dirs.workspace, chatId).lastOrdinal).toBe(baseline.lastOrdinal);
    const valid = await post(client, { ...input, clientRequestId: 'r'.repeat(256), clientMessageId: 'm'.repeat(256),
      title: '\u{1f4a1}'.repeat(120) });
    expect(valid.status).toBe(200);
    expect(readPublicationLedger(dirs.workspace, chatId).lastOrdinal).toBe(baseline.lastOrdinal + 1);
  }, { executionBackend: 'in-process' });
}, 120_000);

for (const scope of ['chat', 'workspace'] as const) {
  for (const resource of ['count', 'bytes'] as const) {
    test(`CLI rows settle a ${scope} ${resource} burst`, async () => {
      await withCliFixture(`row-burst-${scope}-${resource}`, async f => {
        const { client, dirs } = f;
        const limit = scope === 'chat' ? 8 : 128;
        const chats: { chatId: string; view: string }[] = [];
        for (let i = 0; i < (scope === 'chat' ? 1 : 17); i++) {
          const chatId = f.newChatId();
          const { turnId } = await client.startDirectChat({
            chatId, content: `Capacity fixture ${i}`, agent: f.directAgents.openAi, projectPath: f.executionDirs.project,
          });
          await client.waitForTurnTerminal(chatId, turnId);
          chats.push({ chatId, view: readPublicationLedger(dirs.workspace, chatId).viewId });
        }
        const inputs = Array.from({ length: limit + 1 }, (_, i) => {
          const { chatId, view } = chats[scope === 'chat' ? 0 : Math.floor(i / 8)];
          return row(chatId, view, `capacity-${i}`, resource === 'bytes' ? block : 'small', i === limit && resource === 'bytes' ? 'X' : undefined);
        });
        const responses = await Promise.all(inputs.map(input => post(client, input)));
        const writes = await Promise.all(responses.map((response, index) => readWrite(inputs[index], response)));
        for (const chat of chats) {
          const expected = writes.filter(write => write.request.chatId === chat.chatId);
          const stored = readPublicationLedger(dirs.workspace, chat.chatId).rows
            .filter(item => item.client_message_id?.startsWith('capacity-'));
          expect(stored.map(item => [item.client_message_id, item.ordinal]).sort())
            .toEqual(expected.map(({ receipt }) => [receipt.clientMessageId, receipt.ordinal]).sort());
        }
      }, { executionBackend: 'in-process' });
    }, 120_000);
  }
}

async function checkExecutorCliRows(backend: Exclude<ExecutionBackend, 'in-process'>) {
  const scripted = startScriptedOpenCodeTestEnvironment({ proxy: true });
  try {
    await withCliFixture(`cli-row-serialized-${backend}`, async f => {
      expect(cliRuntime(f)).toBe('executor');
      scripted.model.scriptTurn([chatCompletionsText('Synthetic fork source')]);
      const { client, dirs } = f;
      const chatId = f.newChatId();
      const { turnId } = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: f.executionDirs.project, command: 'Seed native fork',
      }));
      await client.waitForTurnTerminal(chatId, turnId);
      const baseline = readPublicationLedger(dirs.workspace, chatId);
      const browsers = [client, await f.connectObserver('cli-row-fork-witness')];
      for (const browser of browsers) {
        expect(await browser.subscribe(chatId, baseline.viewId, baseline.lastOrdinal))
          .toMatchObject({ chatId, transcriptViewId: baseline.viewId, throughOrdinal: baseline.lastOrdinal, messages: [] });
      }
      const cursors = browsers.map(browser => browser.markEvents());
      const session = await openCodeNativeSession(f, chatId);
      const forkPath = `/session/${encodeURIComponent(session.agentSessionId)}/fork`;
      const transport = OpenCodeTransportController.forFixture(f);
      await transport.holdNextResponse(forkPath);
      const targetId = f.newChatId();
      const fork = client.forkChat({ sourceChatId: chatId, chatId: targetId });
      void fork.catch(() => undefined);
      const held = await transport.waitForResponseHeld(forkPath);
      const inputs = Array.from({ length: 9 }, (_, index) => row(chatId, baseline.viewId, `gateway-${index}`, `Gateway row ${index}`));
      const pending = Promise.all(inputs.map(async input => readWrite(input, await post(client, input))));
      void pending.catch(() => undefined);
      try {
        await client.ping();
        expect(readPublicationLedger(dirs.workspace, chatId)).toEqual(baseline);
      } finally {
        await transport.releaseResponse(held);
        await Promise.allSettled([fork, pending]);
      }
      expect((await fork).chat.id).toBe(targetId);
      const writes = await pending;
      expect(writes).toHaveLength(inputs.length);
      const sentinelInput = row(chatId, baseline.viewId, 'gateway-sentinel', 'Synthetic publication sentinel');
      const sentinel = await readWrite(sentinelInput, await post(client, sentinelInput));
      const retry = { ...inputs[0], clientRequestId: 'gateway-duplicate' };
      const duplicate = (await readWrite(retry, await post(client, retry))).receipt;
      expect(duplicate).toMatchObject({ status: 'duplicate', ordinal: writes[0].receipt.ordinal,
        clientRequestId: retry.clientRequestId, timestamp: writes[0].receipt.timestamp });
      expect(readPublicationLedger(dirs.workspace, chatId).lastOrdinal).toBe(sentinel.receipt.ordinal);

      const retrySentinelInput = row(chatId, baseline.viewId, 'gateway-retry-sentinel', 'Synthetic duplicate witness sentinel');
      const retrySentinel = await readWrite(retrySentinelInput, await post(client, retrySentinelInput));
      const committed = readPublicationLedger(dirs.workspace, chatId);
      for (const [index, browser] of browsers.entries()) {
        const events = await readThroughRowSentinel(browser, retrySentinel, cursors[index], `publication sentinel, socket ${index + 1}`);
        const proof = { socket: String(index + 1), chatId, baseline, committed,
          events, writes: [...writes, sentinel], sentinel: retrySentinel };
        assertSocketCliRowSuffix(proof);
        if (index === 1) {
          const firstSentinel = events.findIndex(event => event.type === 'chat-messages'
            && event.chatId === chatId && event.lastOrdinal === sentinel.receipt.ordinal);
          expect(firstSentinel).toBeGreaterThanOrEqual(0);
          const planted = [...events];
          planted.splice(events.length - 1, 0, events[firstSentinel]);
          expect(() => assertSocketCliRowSuffix({ ...proof, events: planted })).toThrow(
            `noncontiguous publication after ${sentinel.receipt.ordinal}`);
        }
      }

      const cliContent = 'Synthetic post-fork gateway row';
      const cli = await runCli(f, ['add-row', chatId, '--type', 'notice', cliContent], 'executor');
      expect(cli.exitCode).toBe(0);
      const afterCli = readPublicationLedger(dirs.workspace, chatId);
      expect(afterCli.lastOrdinal).toBe(committed.lastOrdinal + 1);
      expect(afterCli.rows.at(-1)?.payload_json).toContain(cliContent);
    }, {
      ...scripted,
      executionBackend: backend,
    });
  } finally {
    scripted.dispose();
  }
}

for (const backend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test.skipIf(process.platform !== 'linux')(
    `CLI rows share the workflow lock with a real fork and publish once (${backend})`,
    () => checkExecutorCliRows(backend), 120_000,
  );
}
