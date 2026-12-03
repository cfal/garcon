import { describe, expect, test } from 'bun:test';
import type { AddChatRowResponse } from '../../../contract/chat-row-contracts.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { chatOwnerGate } from '../../support/chat-owner-gate.js';
import { runCli, withCliFixture, type IntegrationFixture } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import {
  assertSocketLedger, readPublicationLedger, type PublicationWrite,
} from '../../support/ledger-publication-witness.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

const rows = '/api/v1/chats/rows';
const native = process.env.GARCON_TEST_CONTROLLER === 'rust';
type Row = PublicationWrite['request'];
type Gate = ReturnType<typeof chatOwnerGate>;
const block = 64 * 1024;

function row(chatId: string, view: string, id: string, content = id): Row {
  return {
    chatId, transcriptViewId: view, clientMessageId: id, clientRequestId: id,
    content, presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
  };
}

async function seed(fixture: IntegrationFixture, name: string) {
  const chatId = fixture.newChatId();
  const { turnId } = await fixture.client.startDirectChat({
    chatId, content: name, agent: fixture.directAgents.openAi, projectPath: fixture.executionDirs.project,
  });
  await fixture.client.waitForTurnTerminal(chatId, turnId);
  return { chatId, baseline: readPublicationLedger(fixture.dirs.workspace, chatId) };
}

async function withGate<T>(
  name: string,
  run: (fixture: IntegrationFixture, gate: Gate) => Promise<T>,
  extra = {},
) {
  const gate = chatOwnerGate();
  try {
    return await withCliFixture(name, async fixture => {
      try { return await run(fixture, gate); }
      finally { gate.releaseAll(); }
    }, { serverEnvironment: { ...gate.environment, ...extra } });
  } finally {
    gate.close();
  }
}

function post(client: GarconTestClient, input: Row, signal?: AbortSignal) {
  const pending = client.fetch(rows, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(input),
    signal,
  });
  void pending.catch(() => undefined);
  return pending;
}

async function add(client: GarconTestClient, request: Row): Promise<PublicationWrite> {
  const receipt = await client.post<AddChatRowResponse>(rows, request);
  expect(receipt).toMatchObject({
    chatId: request.chatId, transcriptViewId: request.transcriptViewId,
    clientRequestId: request.clientRequestId, clientMessageId: request.clientMessageId,
    status: 'appended',
  });
  return { request, receipt };
}

function waitForRow(client: GarconTestClient, request: Row, afterIndex: number) {
  return client.waitForEvent((event): event is ChatMessagesMessage =>
    event.type === 'chat-messages' && event.chatId === request.chatId
    && event.transcriptViewId === request.transcriptViewId
    && event.messages.some(({ message }) => message.type === 'cli-row' && message.content === request.content),
  `durable owner proof row ${request.clientMessageId}`, { afterIndex, timeoutMs: 20_000 });
}

function waitForRequest(gate: Gate, phase: string, request: Row) {
  return gate.waitFor(phase, request.clientRequestId, event =>
    !Array.isArray(event) && event.requestId === request.clientRequestId && event.chatId === request.chatId
    && event.viewId === request.transcriptViewId && event.messageId === request.clientMessageId);
}

function admitted(gate: Gate, request: Row) {
  return waitForRequest(gate, 'admitted', request);
}

function durableRow(f: IntegrationFixture, input: Row) {
  return readPublicationLedger(f.dirs.workspace, input.chatId).rows.filter(row => row.client_message_id === input.clientMessageId);
}

async function subscribeBoth(f: IntegrationFixture, chatId: string, baseline: ReturnType<typeof readPublicationLedger>) {
  const browsers = [f.client, await f.connectObserver('owner-proof')];
  await Promise.all(browsers.map(browser => browser.subscribe(chatId, baseline.viewId, baseline.lastOrdinal)));
  return browsers.map(browser => ({ browser, cursor: browser.markEvents() }));
}

async function busy(response: Response) {
  expect(response.status).toBe(503);
  expect(await response.json()).toMatchObject({ errorCode: 'TRANSCRIPT_WORK_BUSY', retryable: true });
}

describe('CLI row owner saturation policy', () => {
  for (const scope of ['chat', 'workspace'] as const) {
    for (const resource of ['count', 'bytes'] as const) {
      test(`${scope} ${resource}: exact admission limit and first excess`, async () => {
        await withGate(`owner-${scope}-${resource}`, async (f, gate) => {
          const { client, dirs } = f;
          const limit = scope === 'chat' ? 8 : 128;
          const data = resource === 'bytes' ? 'x'.repeat(block) : 'small';
          const chats = await Promise.all(Array.from({ length: scope === 'chat' ? 1 : 17 },
            (_, index) => seed(f, `Synthetic capacity seed ${index}`)));
          const before = f.fakeProviders.openAi.requests().length;
          const request = (index: number) => {
            const chat = chats[scope === 'chat' ? 0 : Math.floor(index / 8)];
            return row(chat.chatId, chat.baseline.viewId, `capacity-${index}`, data);
          };
          const target = chats.at(-1)!;
          const excess = {
            ...row(target.chatId, target.baseline.viewId, 'first-excess', data),
            title: resource === 'bytes' ? 'X' : 'Refused row',
          };
          const browser = await f.connectObserver('owner-capacity');
          await browser.subscribe(target.chatId, target.baseline.viewId, target.baseline.lastOrdinal);
          const cursor = browser.markEvents();
          const count = resource === 'bytes' ? limit - 1 : limit;
          const filled = Array.from({ length: count }, (_, index) => request(index));
          const exact = row(target.chatId, target.baseline.viewId, 'exact-byte-limit', data);
          if (!native) {
            const responses = await Promise.all([...filled, ...(resource === 'bytes' ? [exact] : []), excess].map(input => post(client, input)));
            expect(responses.map(response => response.status)).toEqual(Array(limit + 1).fill(200));
            expect(readPublicationLedger(dirs.workspace, target.chatId).rows.filter(item => item.client_message_id === excess.clientMessageId)).toHaveLength(1);
            return;
          }
          const heads = filled.filter((_, index) => index % 8 === 0);
          const holds = heads.map(input => gate.hold('before-sql', input.clientRequestId));
          const responses = heads.map(input => post(client, input));
          const releases = await Promise.all(holds.map(entered => entered()));
          responses.push(...filled.filter((_, index) => index % 8 !== 0).map(input => post(client, input)));
          await Promise.all(filled.map(input => waitForRequest(gate, 'admitted', input)));
          await busy(await post(client, excess));
          if (resource === 'bytes') {
            const exactSql = scope === 'workspace' ? gate.hold('before-sql', exact.clientRequestId) : undefined;
            responses.push(post(client, exact));
            await waitForRequest(gate, 'admitted', exact);
            if (exactSql) releases.push(await exactSql());
            await busy(await post(client, { ...excess, clientRequestId: 'excess-at-exact-limit' }));
          }
          expect(gate.observations.filter(({ phase, event }) => phase === 'admitted'
            && !Array.isArray(event) && [excess.clientRequestId, 'excess-at-exact-limit'].includes(event.requestId))).toHaveLength(0);
          expect(readPublicationLedger(dirs.workspace, target.chatId).rows.some(item => item.client_message_id === excess.clientMessageId)).toBe(false);
          if (scope === 'chat' && resource === 'count') {
            const beforeGateway = gate.observations.length;
            const cli = await runCli(f, ['add-row', target.chatId, '--type', 'notice', 'cli-overload']);
            expect(cli.exitCode).not.toBe(0);
            expect(cli.stdout).toBe('');
            expect(cli.stderr).toContain('HTTP 503, TRANSCRIPT_WORK_BUSY');
            expect(gate.observations.slice(beforeGateway).map(({ phase }) => phase)).toEqual([
              'before-adoption', 'after-adoption',
            ]);
          }
          for (const release of releases) release();
          const settled = await Promise.all(responses);
          expect(settled.map(response => response.status)).toEqual(Array(limit).fill(200));
          const sentinel = row(target.chatId, target.baseline.viewId, 'counts-sentinel');
          await add(client, sentinel);
          await waitForRow(browser, sentinel, cursor);
          expect(browser.eventsSince(cursor).some(event =>
            event.type === 'chat-messages' && event.chatId === target.chatId
            && event.messages.some(({ message }) => message.type === 'cli-row' && message.title === excess.title))).toBe(false);
          const beforeRetry = readPublicationLedger(dirs.workspace, target.chatId);
          expect(beforeRetry.rows.filter(item => item.client_message_id === excess.clientMessageId)).toHaveLength(0);
          expect(beforeRetry.rows.some(item => item.payload_json.includes('cli-overload'))).toBe(false);
          const retried = await add(client, { ...excess, clientRequestId: 'explicit-retry' });
          expect(retried.receipt.ordinal).toBe(beforeRetry.lastOrdinal + 1);
          expect(readPublicationLedger(dirs.workspace, target.chatId).rows.filter(item => item.client_message_id === excess.clientMessageId)).toHaveLength(1);
          expect(f.fakeProviders.openAi.requests()).toHaveLength(before);
        });
      }, 120_000);
    }
  }
});

for (const order of ['producer-first', 'row-first'] as const) {
  test.skipIf(!native)(`row owner shares live producer and Stop ordering: ${order}`, async () => {
    const claude = await startScriptedClaudeTestEnvironment();
    try {
      await withGate(`owner-${order}`, async (f, gate) => {
        const { client, dirs } = f;
        const other = await seed(f, 'Unrelated owner seed');
        const chatId = f.newChatId();
        claude.model.scriptTurn([claudeText('Seeded by the scripted provider')]);
        const started = await client.startChat(liveClaudeStartRequest({
          chatId, projectPath: f.executionDirs.project, command: 'Set the seed', permissionMode: 'bypassPermissions',
        }));
        await client.waitForTurnTerminal(chatId, started.turnId, { timeoutMs: 25_000 });
        const baseline = readPublicationLedger(dirs.workspace, chatId);
        const browsers = await subscribeBoth(f, chatId, baseline);
        const answer = `Synthetic provider answer for ${order}`;
        const toolId = 'toolu_owner_proof';
        const providerBatch = claude.model.scriptHeldTurn([
          claudeText(answer), claudeToolUse(toolId, 'Bash', { command: 'printf %s owner-tool-result' }),
        ]);
        const followUp = claude.model.scriptHeldTurn([claudeText('Only reached if Stop did not interrupt')]);
        const content = 'Produce a batch and then await the next model response';
        const input = { ...liveClaudeRunRequest({ chatId, command: content, permissionMode: 'bypassPermissions' }), transcriptViewId: baseline.viewId };
        try {
          const turn = await client.runChat(input);
          if (!turn.turnId) throw new Error('No accepted provider turn');
          await withTimeout(providerBatch.requested, 25_000, () => 'Timed out waiting for scripted provider batch');
          const first = row(chatId, baseline.viewId, 'first-row');
          const firstSql = gate.hold('before-sql', first.clientRequestId);
          const adopt = gate.hold('before-adoption', first.clientRequestId);
          const foreign = order === 'producer-first' ? gate.hold('foreign-lock', first.clientRequestId) : undefined;
          const response = post(client, first);
          (await adopt())(foreign ? 'L' : '.');
          const captured = await admitted(gate, first);
          if (Array.isArray(captured) || captured.slot === null) throw new Error('Missing owner slot identity');
          if (foreign) {
            const releaseForeign = await foreign();
            expect(await waitForRequest(gate, 'owner-lock-wait', first)).toEqual(captured);
            providerBatch.release();
            await withTimeout(followUp.requested, 25_000, () => 'Timed out waiting for scripted tool completion');
            const visible = await client.waitForEvent((event): event is ChatMessagesMessage =>
              event.type === 'chat-messages' && event.chatId === chatId && event.messages.some(
                ({ message }) => message.type === 'assistant-message' && message.content === answer,
              ), 'producer batch before the waiting CLI row', { afterIndex: browsers[0].cursor, timeoutMs: 20_000 });
            expect(durableRow(f, first)).toHaveLength(0);
            expect(visible.lastOrdinal).toBeGreaterThan(baseline.lastOrdinal);
            releaseForeign();
          }
          const releaseFirstSql = await firstSql();
          const waiting = Array.from({ length: 7 }, (_, index) => row(chatId, baseline.viewId, `mailbox-${index}`));
          const rest = [];
          for (const item of waiting) {
            rest.push(post(client, item));
            const actual = await admitted(gate, item);
            expect(actual).toMatchObject({ chatId, incarnation: captured.incarnation, slot: captured.slot });
          }
          const unrelated = row(other.chatId, other.baseline.viewId, 'other-progress');
          const watcherB = browsers[1].browser;
          await watcherB.subscribe(other.chatId, other.baseline.viewId, other.baseline.lastOrdinal);
          const cursorB = watcherB.markEvents();
          const writeB = await add(client, unrelated);
          await waitForRow(watcherB, unrelated, cursorB);
          expect(durableRow(f, unrelated)[0]?.ordinal).toBe(writeB.receipt.ordinal);
          expect(durableRow(f, first)).toHaveLength(0);
          if (foreign) {
            const acquiredStop = gate.hold('workflow-lock-acquired', `chat:${chatId}`);
            const stopCursor = gate.observations.length;
            const stop = client.stopChat({ chatId, clientRequestId: 'ordered-stop' });
            void stop.catch(() => undefined);
            await gate.waitFor('workflow-lock-wait', 'Stop waiting behind the in-flight row', event =>
              Array.isArray(event) && event.length === 1 && event[0] === `chat:${chatId}`, stopCursor);
            releaseFirstSql();
            const releaseStop = await acquiredStop();
            expect(durableRow(f, first)).toHaveLength(1);
            expect(durableRow(f, waiting[0])).toHaveLength(0);
            releaseStop();
            expect(await stop).toMatchObject({ outcome: 'interrupt-requested', clientRequestId: 'ordered-stop' });
          } else {
            releaseFirstSql();
            await waitForRow(browsers[0].browser, first, browsers[0].cursor);
            providerBatch.release();
            await withTimeout(followUp.requested, 25_000, () => 'Timed out waiting for scripted tool completion');
            expect(await client.stopChat({ chatId, clientRequestId: 'ordered-stop' })).toMatchObject({ outcome: 'interrupt-requested' });
          }
          const firstResponse = await response;
          expect(firstResponse.status).toBe(200);
          const firstReceipt = await firstResponse.json() as AddChatRowResponse;
          expect((await Promise.all(rest)).map(result => result.status)).toEqual(Array(7).fill(200));
          await Promise.all(browsers.map(({ browser, cursor }) => browser.waitForTurnTerminal(chatId, turn.turnId, {
            afterIndex: cursor, timeoutMs: 25_000,
          })));
          const tail = await add(client, row(chatId, baseline.viewId, 'tail-after-stop'));
          const sentinel = await add(client, row(chatId, baseline.viewId, 'ordered-sentinel'));
          await Promise.all(browsers.map(({ browser, cursor }) => waitForRow(browser, sentinel.request, cursor)));
          const unrelatedSentinel = row(other.chatId, other.baseline.viewId, 'other-sentinel');
          await add(client, unrelatedSentinel);
          await waitForRow(watcherB, unrelatedSentinel, cursorB);
          expect(watcherB.eventsSince(cursorB).some(event => event.type === 'chat-messages'
            && event.chatId === other.chatId && event.messages.some(({ message }) =>
              message.type === 'cli-row' && message.content === first.content))).toBe(false);
          const committed = readPublicationLedger(dirs.workspace, chatId);
          const answerRow = committed.rows.find(item => item.ordinal > baseline.lastOrdinal && item.kind === 'provider-row'
            && item.payload_json.includes(answer));
          const terminal = committed.rows.find(item => item.ordinal > baseline.lastOrdinal && item.kind === 'run-ended');
          expect(answerRow).toBeDefined();
          expect(terminal).toBeDefined();
          expect(durableRow(f, first)[0]?.ordinal).toBe(firstReceipt.ordinal);
          if (foreign) {
            expect(answerRow!.ordinal).toBeLessThan(firstReceipt.ordinal);
            expect(firstReceipt.ordinal).toBeLessThan(terminal!.ordinal);
          } else {
            expect(firstReceipt.ordinal).toBeLessThan(answerRow!.ordinal);
          }
          for (const { browser, cursor } of browsers) assertSocketLedger({
            socket: `owner ${order}`, chatId, baseline, committed, tail, sentinel, events: browser.eventsSince(cursor),
            turn: { turnId: turn.turnId, outcome: 'interrupted', answer, content, clientRequestId: input.clientRequestId, clientMessageId: input.clientMessageId },
          });
        } finally {
          providerBatch.release();
          followUp.release();
        }
      }, claude.serverEnvironment);
    } finally {
      claude.dispose();
    }
  }, 120_000);
}

test.skipIf(!native)('owner cancellation before SQL and dropped waiter after a known commit are distinct', async () => {
  const process = await withGate('owner-cancel-and-drop', async (f, gate) => {
    const { client } = f;
    const { chatId, baseline } = await seed(f, 'Waiter lifecycle seed');
    const browsers = await subscribeBoth(f, chatId, baseline);
    const cancelled = row(chatId, baseline.viewId, 'cancelled');
    const sql = gate.hold('before-sql', cancelled.clientRequestId);
    const refusal = post(client, cancelled);
    await admitted(gate, cancelled);
    (await sql())('C');
    expect((await refusal).ok).toBe(false);
    expect(durableRow(f, cancelled)).toHaveLength(0);

    const input = row(chatId, baseline.viewId, 'observer-error');
    const registered = gate.hold('after-registration', input.clientRequestId);
    const replyHeld = gate.hold('before-reply', input.clientRequestId);
    const controller = new AbortController();
    const response = post(client, input, controller.signal);
    const receipt = await admitted(gate, input);
    const observeDrop = await registered();
    expect(await waitForRequest(gate, 'after-registration', input)).toEqual(receipt);
    const [stored] = durableRow(f, input);
    expect(stored?.ordinal).toBe(baseline.lastOrdinal + 1);
    controller.abort();
    expect(await rejectionOf(response)).toMatchObject({ name: 'AbortError' });
    observeDrop('D');
    const release = await replyHeld();
    expect(await waitForRequest(gate, 'waiter-dropped', input)).toEqual(receipt);
    const queued = [];
    for (let i = 0; i < 7; i++) {
      const queuedRow = row(chatId, baseline.viewId, `waiter-queued-${i}`);
      queued.push(post(client, queuedRow));
      const event = await admitted(gate, queuedRow);
      expect(event).toMatchObject({ slot: !Array.isArray(receipt) && receipt.slot });
    }
    await busy(await post(client, row(chatId, baseline.viewId, 'waiter-credit-excess')));
    release();
    await Promise.all(queued);

    const duplicate = await client.post<AddChatRowResponse>(rows, { ...input, clientRequestId: 'retry-after-disconnect' });
    expect(duplicate).toMatchObject({
      status: 'duplicate', ordinal: stored.ordinal, timestamp: stored.at,
    });
    const sentinel = await add(client, row(chatId, baseline.viewId, 'waiter-sentinel'));
    for (const { browser, cursor } of browsers) {
      await waitForRow(browser, sentinel.request, cursor);
      const live = browser.eventsSince(cursor).flatMap(event => event.type === 'chat-messages' && event.chatId === chatId
        ? event.messages.flatMap(({ message }) => message.type === 'cli-row' ? [message.content] : [])
        : []);
      expect(live).toEqual([input.content, ...Array.from({ length: 7 }, (_, i) => `waiter-queued-${i}`), sentinel.request.content]);
    }
    expect(durableRow(f, input)).toHaveLength(1);
    return f.garcon;
  }, { GARCON_RS_TEST_CLI_ROW_OBSERVER_FAILURE: 'observer-error' });
  const logCount = (message: string) => process.logs.filter(line => line.includes(message)).length;
  expect(logCount('fixture chat row registered in Q1')).toBe(1);
  expect(logCount('Transcript commit listener failed: fixture chat row observer failed')).toBe(1);
}, 60_000);

test.skipIf(!native)('owner fences an indeterminate write without a live success frame', async () => {
  await withGate('owner-unknown', async (f, gate) => {
    const { client } = f;
    const { chatId, baseline } = await seed(f, 'Unknown outcome seed');
    const unrelated = await seed(f, 'Unknown outcome unrelated chat');
    const observers = await subscribeBoth(f, chatId, baseline);
    const input = row(chatId, baseline.viewId, 'uncertain-write');
    const posted = post(client, input);
    await admitted(gate, input);
    const response = await posted;
    expect(response.status).toBe(422);
    expect(await response.json()).toMatchObject({ errorCode: 'TRANSCRIPT_UNAVAILABLE' });
    expect(durableRow(f, input)).toHaveLength(1);
    const retry = await post(client, { ...input, clientRequestId: 'uncertain-retry' });
    expect(retry.status).toBe(422);
    expect(durableRow(f, input)).toHaveLength(1);
    const sentinel = row(unrelated.chatId, unrelated.baseline.viewId, 'unrelated-after-fence');
    await Promise.all(observers.map(({ browser }) => browser.subscribe(unrelated.chatId, unrelated.baseline.viewId, unrelated.baseline.lastOrdinal)));
    await add(client, sentinel);
    for (const { browser, cursor } of observers) {
      await waitForRow(browser, sentinel, cursor);
      expect(browser.eventsSince(cursor).some(event =>
        event.type === 'chat-messages' && event.chatId === chatId
        && event.messages.some(({ message }) => message.type === 'cli-row' && message.content === input.content))).toBe(false);
    }
  }, { GARCON_RS_TEST_CLI_ROW_LOST_COMMIT_RECEIPT: 'uncertain-write' });
}, 60_000);

test.skipIf(!native)('owner fences stale adoption and old slots without retiring a same-ID successor', async () => {
  await withGate('owner-incarnations', async (f, gate) => {
    const { client, dirs } = f;
    const { chatId, baseline } = await seed(f, 'Original incarnation');
    async function recreate() {
      const result = await client.startDirectChat({
        chatId, content: 'Successor incarnation', agent: f.directAgents.openAi,
        projectPath: f.executionDirs.project,
      });
      await client.waitForTurnTerminal(chatId, result.turnId);
      return readPublicationLedger(dirs.workspace, chatId);
    }
    const early = row(chatId, baseline.viewId, 'paused-adoption');
    const inAdoption = gate.hold('after-adoption', early.clientRequestId);
    const oldOffer = post(client, early);
    const allowOldOffer = await inAdoption();

    const old = row(chatId, baseline.viewId, 'old-slot');
    const oldBeforeAdoption = gate.hold('before-adoption', old.clientRequestId);
    const oldAfterAdoption = gate.hold('after-adoption', old.clientRequestId);
    const foreignLock = gate.hold('foreign-lock', old.clientRequestId);
    const oldReply = gate.hold('before-reply', old.clientRequestId);
    const offered = post(client, old);
    (await oldBeforeAdoption())('L');
    const unlock = await foreignLock();
    const allowAdmission = await oldAfterAdoption();
    const deleteCursor = gate.observations.length;
    const deleting = client.deleteChat(chatId);
    void deleting.catch(() => undefined);
    await gate.waitFor('workflow-lock-wait', 'delete waiting before old owner', event =>
      Array.isArray(event) && event.length === 1 && event[0] === `chat:${chatId}`, deleteCursor);
    allowAdmission();
    const oldId = await admitted(gate, old);
    expect(await waitForRequest(gate, 'owner-lock-wait', old)).toEqual(oldId);
    unlock();
    expect(await deleting).toMatchObject({ success: true });
    const releaseOldReply = await oldReply();
    const newBaseline = await recreate();
    expect(newBaseline.viewId).not.toBe(baseline.viewId);
    const successor = row(chatId, newBaseline.viewId, 'new-slot');
    const newSql = gate.hold('before-sql', successor.clientRequestId);
    const next = post(client, successor);
    const newId = await admitted(gate, successor);
    expect(newId).not.toMatchObject({ incarnation: !Array.isArray(oldId) && oldId.incarnation });
    const releaseNewSql = await newSql();
    releaseOldReply();
    expect((await offered).status).toBe(404);
    allowOldOffer();
    expect((await oldOffer).status).toBe(404);
    const after = row(chatId, newBaseline.viewId, 'successor-still-active');
    const following = post(client, after);
    expect(await admitted(gate, after)).toMatchObject({
      slot: !Array.isArray(newId) && newId.slot,
      incarnation: !Array.isArray(newId) && newId.incarnation,
    });
    releaseNewSql();
    expect((await next).status).toBe(200);
    expect((await following).status).toBe(200);
    const idle = row(chatId, newBaseline.viewId, 'after-idle-retirement');
    await add(client, idle);
    const afterIdle = await admitted(gate, idle);
    expect(afterIdle).toMatchObject({ incarnation: !Array.isArray(newId) && newId.incarnation });
    expect(afterIdle).not.toMatchObject({ slot: !Array.isArray(newId) && newId.slot });
    expect(durableRow(f, { ...old, transcriptViewId: newBaseline.viewId })).toHaveLength(0);
    expect(durableRow(f, { ...early, transcriptViewId: newBaseline.viewId })).toHaveLength(0);
  });
}, 90_000);

test.skipIf(!native)('shutdown waits for the admitted owner before restarting storage', async () => {
  await withGate('owner-shutdown', async (f, gate) => {
    const { client } = f;
    const { chatId, baseline } = await seed(f, 'Shutdown owner seed');
    const input = row(chatId, baseline.viewId, 'shutdown-row');
    const beforeSql = gate.hold('before-sql', input.clientRequestId);
    const response = post(client, input);
    await admitted(gate, input);
    const release = await beforeSql();
    const restarting = f.restartGarcon();
    void restarting.catch(() => undefined);
    await gate.waitFor('supervisor-sealed', 'shutdown sealed the row owner', Array.isArray);
    expect(durableRow(f, input)).toHaveLength(0);
    release();
    await restarting;
    await response.catch(() => undefined);
    expect(durableRow(f, input).map(row => row.ordinal)).toEqual([baseline.lastOrdinal + 1]);
    expect(await f.client.post<AddChatRowResponse>(rows, { ...input, clientRequestId: 'restart-retry' }))
      .toMatchObject({ status: 'duplicate', ordinal: baseline.lastOrdinal + 1 });
  });
}, 90_000);
