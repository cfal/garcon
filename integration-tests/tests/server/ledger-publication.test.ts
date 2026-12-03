import { expect, test } from 'bun:test';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import type { AddChatRowRequest, AddChatRowResponse } from '../../../contract/chat-row-contracts.js';
import { parseAgentChildOutcome } from '../../../contract/garcon-agent-result.js';
import { garconCommandResultContent } from '../../../contract/garcon-command-results.js';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { assertSocketLedger, readPublicationLedger } from '../../support/ledger-publication-witness.js';

const wait = { timeoutMs: 15_000 };

test('both browsers receive each committed chat prefix before its terminal effects', async () => {
  await withIntegrationFixture('ledger-publication', async (fixture) => {
    const { client, dirs, directAgents: { openAiResponses: agent }, fakeProviders: { openAiResponses: model } } = fixture;
    const observer = await fixture.connectObserver('ledger-witness');
    const browsers = [client, observer];
    const answer = 'Synthetic committed answer';
    const chats = [];
    for (const outcome of ['finished', 'interrupted'] as const) {
      const chatId = fixture.newChatId();
      const seeded = await client.startDirectChat({ chatId, agent, projectPath: dirs.project, content: `Seed ${outcome}` });
      await Promise.all(browsers.map(browser => browser.waitForTurnTerminal(chatId, seeded.turnId, wait)));
      const baseline = readPublicationLedger(dirs.workspace, chatId);
      for (const browser of browsers) {
        const subscription = await browser.subscribe(chatId, baseline.viewId, baseline.lastOrdinal);
        expect(subscription).toMatchObject({ chatId, transcriptViewId: baseline.viewId, throughOrdinal: baseline.lastOrdinal, messages: [] });
      }
      const content = `Synthetic ${outcome} input`;
      chats.push({ chatId, outcome, baseline, content, held: model.holdNext({ lastUserText: content }),
        clientRequestId: `${outcome}-request`, clientMessageId: `${outcome}-input` });
    }
    const cursors = browsers.map(browser => browser.markEvents());
    const turns = await Promise.all(chats.map(async ({ chatId, content, outcome, clientRequestId, clientMessageId, held }) => {
      const accepted = await client.runDirectChat({ chatId, agent, content, clientRequestId, clientMessageId });
      expect(accepted).toMatchObject({ chatId, clientRequestId, status: 'accepted' });
      if (!accepted.turnId) throw new Error(`No accepted turn for ${chatId}`);
      expect((await held.received).lastUserText).toBe(content);
      return { turnId: accepted.turnId, outcome, clientRequestId, clientMessageId, content,
        answer: outcome === 'finished' ? answer : undefined };
    }));
    const [finished, interrupted] = chats;
    expect(finished.held.releaseText(answer)).toBe(true);
    const [, stop] = await Promise.all([
      interrupted.held.expectAbort(),
      client.stopChat({ chatId: interrupted.chatId, clientRequestId: 'witness-stop' }),
    ]);
    expect(stop).toMatchObject({ clientRequestId: 'witness-stop', chatId: interrupted.chatId, outcome: 'interrupt-requested' });

    const observations = await Promise.all(chats.map(async ({ chatId, baseline }, index) => {
      const turn = turns[index];
      const terminal = await client.waitForTurnTerminal(chatId, turn.turnId, { ...wait, afterIndex: cursors[0] });
      expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: turn.outcome });
      const tailId = `${turn.outcome}-tail`;
      const sentinelId = `${turn.outcome}-sentinel`;
      await appendRow(client, chatId, baseline.viewId, tailId);
      const sentinel = await appendRow(client, chatId, baseline.viewId, sentinelId);
      await Promise.all(browsers.map((browser, socket) => waitForSentinel(browser, sentinel, cursors[socket])));
      const committed = readPublicationLedger(dirs.workspace, chatId);
      return { chatId, baseline, committed, turn, tailId, sentinelId };
    }));
    for (const [socket, browser] of browsers.entries()) {
      const events = browser.eventsSince(cursors[socket]);
      for (const observation of observations) {
        assertSocketLedger({ ...observation, events, socket: socket === 0 ? 'origin' : 'observer' });
      }
    }
  });
}, 60_000);

async function appendRow(client: GarconTestClient, chatId: string, transcriptViewId: string, id: string) {
  const receipt = await client.post<AddChatRowResponse>('/api/v1/chats/rows', {
    chatId, transcriptViewId, clientMessageId: id, clientRequestId: id,
    content: id, presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
  } satisfies AddChatRowRequest);
  expect(receipt).toMatchObject({ chatId, transcriptViewId, clientMessageId: id, clientRequestId: id, status: 'appended' });
  return receipt;
}

function waitForSentinel(browser: GarconTestClient, sentinel: AddChatRowResponse, afterIndex: number) {
  return browser.waitForEvent((event): event is ChatMessagesMessage =>
    event.type === 'chat-messages' && event.chatId === sentinel.chatId
    && event.transcriptViewId === sentinel.transcriptViewId
    && event.messages.some(({ ordinal, message }) => ordinal === sentinel.ordinal
      && message.type === 'cli-row' && message.content === sentinel.clientMessageId),
  `ordered ledger sentinel ${sentinel.clientMessageId} at ${sentinel.ordinal}`, { ...wait, afterIndex });
}

test('an interrupted child terminal precedes its linked parent result and follow-up child idle on both browsers', async () => {
  await withIntegrationFixture('ledger-publication-delegated', async (fixture) => {
    const { client, dirs, directAgents: { openAiResponses: agent }, fakeProviders: { openAiResponses: model } } = fixture;
    const browsers = [client, await fixture.connectObserver('delegation-witness')];
    const parent = fixture.newChatId();
    const prompt = 'Delegate a synthetic ordering task.';
    const childPrompt = 'Hold this synthetic child task.';
    const ref = 'publication-edge';
    const initial = model.holdNext({ lastUserText: prompt });
    const child = model.holdNext({ lastUserText: childPrompt });
    const acknowledgment = model.holdNext({ lastUserTextIncludes: 'status="accepted"' });
    const followup = model.holdNext({ lastUserTextIncludes: 'status="interrupted"' });
    const cursors = browsers.map(browser => browser.markEvents());
    await client.startDirectChat({ chatId: parent, agent, projectPath: dirs.project, content: prompt });
    await initial.received;
    expect(initial.releaseText(`<garcon-start-agent ref="${ref}" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">${childPrompt}</garcon-start-agent>`)).toBe(true);
    const outcome = (event: ChatMessagesMessage, status: string) => event.chatId === parent
      && event.messages.map(({ message }) => message.type === 'transcript-notice' ? parseAgentChildOutcome(message.detail) : null)
        .find(detail => detail?.ref === ref && detail.status === status);
    const admission = await client.waitForEvent((event): event is ChatMessagesMessage =>
      event.type === 'chat-messages' && !!outcome(event, 'accepted'), 'linked child admission', { ...wait, afterIndex: cursors[0] });
    const admitted = outcome(admission, 'accepted');
    if (!admitted || admitted.status !== 'accepted') throw new Error('Missing accepted child identity');
    const childId = admitted.chatId;
    await child.received;
    expect((await acknowledgment.received).lastUserText).toBe(garconCommandResultContent(admitted));
    expect(acknowledgment.releaseText('Synthetic child admission observed.')).toBe(true);
    await client.waitForEventCount((event): event is AgentRunFinishedMessage =>
      event.type === 'agent-run-finished' && event.chatId === parent, 2,
    'parent delegation and acknowledgment turns finished', { ...wait, afterIndex: cursors[0] });

    const parentLedger = readPublicationLedger(dirs.workspace, parent);
    const childLedger = readPublicationLedger(dirs.workspace, childId);
    expect(admitted.requestViewId).toBe(parentLedger.viewId);
    const request = parentLedger.rows.find(row => row.ordinal === admitted.requestOrdinal);
    expect(request?.kind).toBe('notice');
    if (!request) throw new Error('Missing SQLite delegation source');
    expect(JSON.parse(request.payload_json).value.detail).toMatchObject({ type: 'agent-start-request', command: { ref } });
    for (const [socket, browser] of browsers.entries()) {
      await browser.subscribe(parent, parentLedger.viewId, parentLedger.lastOrdinal);
      await browser.subscribe(childId, childLedger.viewId, childLedger.lastOrdinal);
      const events = browser.eventsSince(cursors[socket]);
      expect(events.some(event => event.type === 'agent-run-finished' && event.chatId === childId)).toBe(false);
      expect(events.some(event => event.type === 'chat-messages' && outcome(event, 'interrupted'))).toBe(false);
    }
    const [, stop] = await Promise.all([child.expectAbort(), client.stopChat({ chatId: childId, clientRequestId: 'stop-ordering-child' })]);
    expect(stop).toMatchObject({ chatId: childId, clientRequestId: 'stop-ordering-child', outcome: 'interrupt-requested' });
    const terminal = await client.waitForTurnTerminal(childId, undefined, { ...wait, afterIndex: cursors[0] });
    expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });
    if (!terminal.turnId || !terminal.clientRequestId) throw new Error('Missing accepted child turn identity');
    const persisted = readPublicationLedger(dirs.workspace, childId);
    const ends = persisted.rows.filter(row => row.ordinal > childLedger.lastOrdinal && row.kind === 'run-ended');
    expect(ends).toHaveLength(1);
    expect(JSON.parse(ends[0].payload_json).value.outcome).toBe('interrupted');
    const endOrdinal = ends[0].ordinal;

    for (const [socket, browser] of browsers.entries()) {
      const afterIndex = cursors[socket];
      const finished = await browser.waitForTurnTerminal(childId, terminal.turnId, { ...wait, afterIndex });
      const result = await browser.waitForEvent((event): event is ChatMessagesMessage =>
        event.type === 'chat-messages' && !!outcome(event, 'interrupted'), 'linked child interruption on parent', { ...wait, afterIndex });
      const completion = outcome(result, 'interrupted');
      expect(completion).toMatchObject({ type: admitted.type, ref, requestViewId: admitted.requestViewId,
        requestOrdinal: admitted.requestOrdinal, status: 'interrupted', chatId: childId, reason: 'user-stop',
        output: { availability: 'unavailable', reason: 'no-final-response' } });
      const terminalIndex = browser.events().indexOf(finished);
      await browser.waitForProcessing(childId, false, { ...wait, afterIndex: terminalIndex + 1 });
      const events = browser.eventsSince(afterIndex);
      const finalRows = events.filter(event => event.type === 'chat-messages' && event.chatId === childId
        && event.transcriptViewId === childLedger.viewId && event.firstOrdinal <= endOrdinal && event.lastOrdinal >= endOrdinal);
      expect(finalRows).toHaveLength(1);
      expect(finalRows[0]).toMatchObject({ turnId: terminal.turnId });
      expect(finished).toMatchObject({ type: 'agent-run-finished', clientRequestId: terminal.clientRequestId, outcome: 'interrupted' });
      expect(events.filter(event => event.type === 'agent-run-finished' && event.chatId === childId)).toHaveLength(1);
      expect(events.filter(event => event.type === 'chat-messages' && outcome(event, 'interrupted'))).toHaveLength(1);
      expect(events.indexOf(finalRows[0]), `socket ${socket + 1}: durable child terminal row before terminal`).toBeLessThan(events.indexOf(finished));
      expect(events.indexOf(finished), `socket ${socket + 1}: child terminal before linked parent result`).toBeLessThan(events.indexOf(result));
      const idle = events.findIndex((event, index) => index > events.indexOf(finished)
        && event.type === 'chat-processing-updated' && event.chatId === childId && event.phase === null);
      expect(events.indexOf(result), `socket ${socket + 1}: linked parent result before follow-up child idle`).toBeLessThan(idle);
      if (!completion) throw new Error('Missing linked interruption result');
      expect((await followup.received).lastUserText).toBe(garconCommandResultContent(completion));
    }
    const receipt = parseAgentTurnReceipt(await client.get(
      `/api/v1/chats/turn-receipt?${new URLSearchParams({ chatId: childId, turnId: terminal.turnId })}`,
    ));
    expect(receipt).toMatchObject({ chatId: childId, turnId: terminal.turnId,
      clientRequestId: terminal.clientRequestId, state: 'interrupted', reason: 'user-stop' });
    expect(followup.releaseText('Synthetic child interruption observed.')).toBe(true);
    await Promise.all(browsers.map((browser, index) => browser.waitForEvent((event): event is ChatMessagesMessage =>
      event.type === 'chat-messages' && event.chatId === parent && event.messages.some(({ message }) =>
        message.type === 'assistant-message' && message.content === 'Synthetic child interruption observed.'),
    'parent consumed linked child result', { ...wait, afterIndex: cursors[index] })));
  });
}, 60_000);
