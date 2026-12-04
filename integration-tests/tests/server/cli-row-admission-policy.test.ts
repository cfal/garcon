import { expect, test } from 'bun:test';
import { fileURLToPath } from 'node:url';
import { parseAddChatRowResponse, type AddChatRowRequest } from '../../../contract/chat-row-contracts.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { cliCommand, cliConfigDir, cliImplementation, cliRuntime, runCli, withCliFixture } from '../../support/cli-fixture.js';
import { executorLaunch, type ExecutionBackend } from '../../support/execution-backend.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { assertSocketCliRowSuffix, readPublicationLedger, type PublicationWrite } from '../../support/ledger-publication-witness.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import { openCodeNativeSession, scriptedOpenCodeStartRequest, startScriptedOpenCodeTestEnvironment } from '../../support/scripted-opencode.js';

const native = process.env.GARCON_TEST_CONTROLLER === 'rust';
const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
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
  await withCliFixture('row-capacity-identifiers', async f => {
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
    test(`CLI row capacity: ${scope} ${resource} burst`, async () => {
      await withCliFixture(`row-capacity-${scope}-${resource}`, async f => {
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
        for (let i = 0; i < responses.length; i++) {
          const response = responses[i];
          if (native && response.status === 503) {
            expect(await response.json()).toMatchObject({ errorCode: 'TRANSCRIPT_WORK_BUSY', retryable: true });
            const retried = await post(client, { ...inputs[i], clientRequestId: `retry-${i}` });
            expect(retried.status).toBe(200);
          } else {
            expect(response.status).toBe(200);
          }
        }
        const last = inputs.at(-1)!;
        expect(readPublicationLedger(dirs.workspace, last.chatId).rows.filter(item => item.client_message_id === last.clientMessageId)).toHaveLength(1);
      }, { executionBackend: 'in-process' });
    }, 120_000);
  }
}

async function checkExecutorCliAdmission(backend: Exclude<ExecutionBackend, 'in-process'>) {
  const scripted = startScriptedOpenCodeTestEnvironment({ proxy: true });
  try {
    await withCliFixture(`cli-row-capacity-${backend}`, async f => {
      expect(cliRuntime(f)).toBe('executor');
      console.log(JSON.stringify({ lane: backend, runtime: 'executor', gatewayConfig: cliConfigDir(f, 'executor'),
        controller: native ? 'rust' : 'original', cliImplementation: cliImplementation('executor'),
        cli: cliCommand('executor')[0], worker: executorLaunch(repoRoot).command[0] }));
      scripted.model.scriptTurn([chatCompletionsText('Synthetic fork source')]);
      const { client, dirs } = f;
      const chatId = f.newChatId();
      const { turnId } = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: f.executionDirs.project, command: 'Seed native fork',
      }));
      await client.waitForTurnTerminal(chatId, turnId);
      const baseline = readPublicationLedger(dirs.workspace, chatId);
      const browsers = native && backend === 'remote-controller-dials'
        ? [client, await f.connectObserver('cli-row-capacity-witness')]
        : [];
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
      const pending = inputs.map(async input => ({ input, response: await post(client, input) }));
      let refused: AddChatRowRequest | undefined;
      const refusedCliBodies: string[] = [];
      try {
        if (native) {
          const { input: refusedInput, response } = await Promise.race(pending);
          refused = refusedInput;
          expect(response.status).toBe(503);
          expect(await response.json()).toMatchObject({ errorCode: 'TRANSCRIPT_WORK_BUSY', retryable: true });
          expect(readPublicationLedger(dirs.workspace, chatId).lastOrdinal).toBe(baseline.lastOrdinal);
          const runtimes = browsers.length ? ['executor', 'controller'] as const : ['executor'] as const;
          for (const runtime of runtimes) {
            const content = `Synthetic refused ${runtime} CLI row`;
            refusedCliBodies.push(content);
            const cli = await runCli(f, ['add-row', chatId, '--type', 'notice', content], runtime);
            expect(cli.exitCode).not.toBe(0);
            expect(cli.stdout).toBe('');
            if (cliImplementation(runtime) === 'rust') {
              expect(cli.stderr).toContain('HTTP 503, TRANSCRIPT_WORK_BUSY');
              expect(cli.stderr).not.toMatch(/may (?:have been accepted|still be running)/);
            } else {
              expect(cli.stderr).toMatch(/may (?:have been accepted|still be running)/);
            }
            console.log(JSON.stringify({ lane: backend, runtime, config: cliConfigDir(f, runtime), cli: cliCommand(runtime)[0],
              refusedPayload: content, diagnostic: cli.stderr.trim() }));
          }
        }
      } finally {
        await transport.releaseResponse(held);
        await Promise.allSettled([fork, ...pending]);
      }
      expect((await fork).chat.id).toBe(targetId);
      const settled = await Promise.all(pending);
      const accepted = settled.filter(({ response }) => response.status === 200);
      expect(accepted).toHaveLength(native ? 8 : 9);
      expect(settled.filter(({ response }) => response.status === 503)).toHaveLength(native ? 1 : 0);
      const stored = readPublicationLedger(dirs.workspace, chatId).rows.slice(baseline.rows.length);
      expect(stored.map(item => item.client_message_id).sort()).toEqual(accepted.map(item => item.input.clientMessageId).sort());
      if (!native) {
        expect((await runCli(f, ['add-row', chatId, '--type', 'notice', 'Synthetic gateway reference'], 'executor')).exitCode).toBe(0);
        return;
      }
      if (!refused) throw new Error('Missing capacity refusal identity');
      const writes = await Promise.all(accepted.map(({ input, response }) => readWrite(input, response)));
      console.log(JSON.stringify({ lane: backend, refusedRequest: refused.clientRequestId, refusedMessage: refused.clientMessageId,
        acceptedReceipts: writes.map(({ receipt }) => receipt) }));
      const sentinelInput = row(chatId, baseline.viewId, 'gateway-sentinel', 'Synthetic capacity witness sentinel');
      const sentinel = await readWrite(sentinelInput, await post(client, sentinelInput));
      const beforeRetry = readPublicationLedger(dirs.workspace, chatId);
      for (const [index, browser] of browsers.entries()) {
        const events = await readThroughRowSentinel(browser, sentinel, cursors[index], `capacity witness sentinel, socket ${index + 1}`);
        assertSocketCliRowSuffix({ socket: String(index + 1), chatId, baseline, committed: beforeRetry, events, writes, sentinel });
        for (const content of [refused.content, ...refusedCliBodies]) {
          expect(events.some(event => event.type === 'chat-messages'
            && event.messages.some(({ message }) => message.type === 'cli-row' && message.content === content))).toBe(false);
        }
        console.log(JSON.stringify({ lane: backend, socket: index + 1, sentinel: sentinel.receipt.ordinal, events }));
      }
      const retry = { ...refused, clientRequestId: `${refused.clientRequestId}-retry` };
      const appended = (await readWrite(retry, await post(client, retry))).receipt;
      const duplicateInput = { ...refused, clientRequestId: `${refused.clientRequestId}-duplicate` };
      const duplicate = (await readWrite(duplicateInput, await post(client, duplicateInput))).receipt;
      expect(appended).toMatchObject({ status: 'appended', ordinal: sentinel.receipt.ordinal + 1,
        clientRequestId: retry.clientRequestId, clientMessageId: refused.clientMessageId });
      expect(duplicate).toMatchObject({ status: 'duplicate', ordinal: appended.ordinal, timestamp: appended.timestamp });
      const afterRetry = readPublicationLedger(dirs.workspace, chatId);
      expect(afterRetry.lastOrdinal).toBe(appended.ordinal);
      expect(afterRetry.rows.filter(item => item.client_message_id === retry.clientMessageId)).toHaveLength(1);
      if (browsers.length) {
        const retrySentinelInput = row(chatId, baseline.viewId, 'gateway-retry-sentinel', 'Synthetic retry witness sentinel');
        const retrySentinel = await readWrite(retrySentinelInput, await post(client, retrySentinelInput));
        const committed = readPublicationLedger(dirs.workspace, chatId);
        for (const [index, browser] of browsers.entries()) {
          const events = await readThroughRowSentinel(browser, retrySentinel, cursors[index], `retry witness sentinel, socket ${index + 1}`);
          const proof = { socket: String(index + 1), chatId, baseline, committed, events,
            writes: [...writes, sentinel, { request: retry, receipt: appended }], sentinel: retrySentinel };
          assertSocketCliRowSuffix(proof);
          console.log(JSON.stringify({ lane: backend, socket: index + 1, retry: appended, duplicate, events }));
          if (index === 1) {
            const messageIndex = (ordinal: number) => events.findIndex(event => event.type === 'chat-messages'
              && event.chatId === chatId && event.lastOrdinal === ordinal);
            const firstSentinel = messageIndex(sentinel.receipt.ordinal);
            const retryIndex = messageIndex(appended.ordinal);
            expect(firstSentinel).toBeGreaterThanOrEqual(0);
            expect(retryIndex).toBeGreaterThan(firstSentinel);
            expect(retryIndex).toBeLessThan(events.length - 1);
            const planted = [...events];
            planted.splice(retryIndex + 1, 0, events[firstSentinel]);
            expect(() => assertSocketCliRowSuffix({ ...proof, events: planted })).toThrow(
              `noncontiguous publication after ${appended.ordinal}`);
            console.log(`socket ${index + 1}: rejected second delivery of sentinel ${sentinel.receipt.ordinal} after retry ${appended.ordinal}`);
          }
        }
      }
    }, {
      executionBackend: backend, resolveServerEnvironment: scripted.resolveServerEnvironment, prepareWorkspace: scripted.prepareWorkspace,
      afterGarconStop: scripted.afterGarconStop, extraDiagnostics: scripted.extraDiagnostics,
    });
  } finally {
    scripted.dispose();
  }
}

for (const backend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test.skipIf(process.platform !== 'linux')(
    `executor CLI preserves the add-row admission policy while a real fork holds the workflow lock (${backend})`,
    () => checkExecutorCliAdmission(backend), 120_000,
  );
}
