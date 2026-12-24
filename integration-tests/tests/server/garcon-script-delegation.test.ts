import { expect, test } from 'bun:test';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import type {
  ChatPreambleSelectionTargetResponse,
  UpdateChatPreambleSelectionResponse,
} from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withTimeout } from '../../support/deferred.js';
import { completeScript, directScriptRunner, resultFromModelInput, prepareScriptWorkspace } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

function delegation(fixture: IntegrationFixture) {
  const parent = fixture.newChatId();
  const run = directScriptRunner(fixture, parent, 'delegation request');
  return { parent, run };
}

const prepareControllerWorkspace = prepareScriptWorkspace({ retire_child: 'allow', send_message: 'deny' });

function acceptedTurn(result: Record<string, unknown>) {
  expect(result.status).toBe('ok');
  const turn = result.value as { chat_id: string; turn_id: string; delivery?: string };
  expect(typeof turn.chat_id).toBe('string');
  expect(typeof turn.turn_id).toBe('string');
  return turn;
}

test('Python preserves an ordered live watch across a Markdown selection change and archives settled siblings', async () => {
  await withIntegrationFixture('script-watch-completed', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = delegation(fixture);
    const slow = openAi.holdNext({ lastUserText: 'Synthetic slow task' });
    const failed = await run([
      'persist["slow"] = start_chat("Synthetic slow task", ref="slow")',
      'return 1 // 0',
    ].join('\n'));
    expect(failed).toMatchObject({
      status: 'error', error: { phase: 'runtime' }, persistStatus: 'discarded',
      effects: [{ kind: 'start_chat', status: 'accepted', ref: 'slow' }],
    });
    const [launch] = failed.effects as [{ chatId: string; turnId: string }];
    expect(typeof launch.chatId).toBe('string');
    expect(typeof launch.turnId).toBe('string');
    const first = { chat_id: launch.chatId, turn_id: launch.turnId };
    await withTimeout(slow.received, 15_000, () => 'Missing slow child request');
    expect(await run('return list_children()')).toMatchObject({
      status: 'ok', value: { items: [{ ...first, ref: 'slow' }] },
    });
    const fast = openAi.holdNext({ lastUserText: 'Synthetic fast task' });
    const second = acceptedTurn(await run('return start_chat(prompt="Synthetic fast task")'));
    await withTimeout(fast.received, 15_000, () => 'Missing fast child request');
    const failing = openAi.holdNext({ lastUserText: 'Synthetic failing task' });
    const third = acceptedTurn(await run('return start_chat(prompt="Synthetic failing task")'));
    await withTimeout(failing.received, 15_000, () => 'Missing failing child request');

    function isAggregate(text: string) {
      return text.startsWith('<garcon-script-result>') && text.includes('"turns":');
    }

    function callbackIds() {
      return openAi.requests().filter(request => isAggregate(request.lastUserText))
        .map(request => (resultFromModelInput(request.lastUserText).value as { watch_id: string }).watch_id);
    }

    async function registerWatch(source: string) {
      const callback = openAi.holdNext({ matchesLastUserText: isAggregate });
      const receipt = await run(source);
      expect(receipt.status).toBe('ok');
      const watchId = (receipt.value as { watch_id: string }).watch_id;
      expect(typeof watchId).toBe('string');
      const { requestViewId, requestOrdinal } = receipt;
      if (typeof requestViewId !== 'string' || typeof requestOrdinal !== 'number') {
        throw new Error('Missing watch request correlation');
      }
      async function receive() {
        const aggregate = await withTimeout(callback.received, 15_000, () => 'Missing watch callback');
        const result = resultFromModelInput(aggregate.lastUserText);
        expect(result).toMatchObject({ status: 'ok', value: { watch_id: watchId } });
        const afterIndex = client.markEvents();
        expect(callback.releaseText('Synthetic collection received')).toBe(true);
        expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex })).type).toBe('agent-run-finished');
        return result.value;
      }
      return { watchId, requestViewId, requestOrdinal, source, receive };
    }

    const title = 'Synthetic Markdown guidance';
    const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const { snapshot } = await client.post<{ snapshot: PreamblesSnapshot }>('/api/v1/preambles', {
      expectedRevision: catalog.revision,
      preamble: { title, content: 'Report **all** results.', enabled: false, scope: { type: 'global' } },
    });
    const markdownId = snapshot.preambles.find(item => item.title === title)?.id;
    if (!markdownId) throw new Error('Missing synthetic Markdown preamble');
    const route = '/api/v1/chats/preambles';
    const target = await client.get<ChatPreambleSelectionTargetResponse>(`${route}?chatId=${parent}`);
    async function select(revision: number, orderedPreambleIds: readonly string[]) {
      const saved = await client.put<UpdateChatPreambleSelectionResponse>(route, {
        chatId: parent, transcriptViewId: target.transcriptViewId, expectedRevision: revision,
        clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), orderedPreambleIds,
      });
      expect(saved.status).toBe('updated');
      expect(saved.selection.orderedPreambleIds).toEqual(orderedPreambleIds);
      return saved.selection.revision;
    }

    const live = await registerWatch(`return watch_turns(turns=${JSON.stringify([first, second, third])})`);
    const original = target.selection.orderedPreambleIds;
    const revision = await select(target.selection.revision, [...original, markdownId]);
    expect(failing.releaseStreamError('Synthetic sibling failure')).toBe(true);
    expect((await client.waitForTurnTerminal(third.chat_id, third.turn_id)).type).toBe('agent-run-failed');
    expect(fast.releaseText('Second answer')).toBe(true);
    expect((await client.waitForTurnTerminal(second.chat_id, second.turn_id)).type).toBe('agent-run-finished');
    expect(callbackIds()).toEqual([]);
    expect(slow.releaseText('First answer')).toBe(true);
    expect((await client.waitForTurnTerminal(first.chat_id, first.turn_id)).type).toBe('agent-run-finished');

    const slowResult = { ...first, status: 'completed', text: 'First answer' };
    const fastResult = { ...second, status: 'completed', text: 'Second answer' };
    const failedResult = { ...third, status: 'failed' };
    const unnamed = await live.receive();
    expect(unnamed).toMatchObject({ turns: [slowResult, fastResult, failedResult] });
    expect(unnamed).not.toHaveProperty('ref');
    expect(callbackIds()).toEqual([live.watchId]);
    await select(revision, original);

    const args = `"${first.chat_id}", "${first.turn_id}"`;
    expect(await run([
      `page = get_turn(${args}, limit_bytes=5)`,
      `return [page, get_turn(${args}, offset=page["next_offset"])]`,
    ].join('\n'))).toMatchObject({
      status: 'ok', value: [
        { ...first, status: 'completed', text: 'First', next_offset: 5 },
        { ...first, status: 'completed', text: ' answer' },
      ],
    });

    const unrelated = delegation(fixture);
    expect(await unrelated.run(`return get_turn(${args})`)).toMatchObject({
      status: 'error', error: { function: 'get_turn', code: 'TURN_REFUSED' },
    });

    const beforeArchive = await client.listChats();
    for (const child of [first, second, third]) {
      expect(beforeArchive.sessions.find(chat => chat.id === child.chat_id)).toMatchObject({ isArchived: false });
    }
    const settled = JSON.stringify([second, third, first]);
    const archive = await registerWatch(`return watch_turns(${settled}, ref="synthetic-batch", archive=True)`);
    expect(archive.watchId).not.toBe(live.watchId);
    expect(await archive.receive()).toMatchObject({
      ref: 'synthetic-batch',
      turns: [fastResult, failedResult, slowResult].map(result => ({ ...result, archive_status: 'archived' })),
    });
    const { sessions } = await client.listChats();
    for (const child of [first, second, third]) {
      expect(sessions.find(chat => chat.id === child.chat_id)).toMatchObject({ isArchived: true });
    }
    const transcript = await client.getMessages(parent, { limit: 200 });
    const viewId = transcript.transcriptViewId;
    expect(live.requestViewId).toBe(viewId);
    expect(archive.requestViewId).toBe(viewId);
    const uses = transcript.messages.filter(entry => entry.message.type === 'garcon-script-tool-use');
    const liveUse = uses.find(entry => entry.ordinal === live.requestOrdinal);
    const archiveUse = uses.find(entry => entry.ordinal === archive.requestOrdinal);
    if (!liveUse || liveUse.message.type !== 'garcon-script-tool-use'
      || !archiveUse || archiveUse.message.type !== 'garcon-script-tool-use') {
      throw new Error('Missing committed watch script requests');
    }
    expect(liveUse.message).toMatchObject({
      type: 'garcon-script-tool-use', kind: 'ordinary', source: { code: live.source },
    });
    expect(archiveUse.message).toMatchObject({
      type: 'garcon-script-tool-use', kind: 'ordinary', source: { code: archive.source },
    });
    const liveToolId = liveUse.message.toolId;
    const archiveToolId = archiveUse.message.toolId;
    expect(liveToolId).not.toBe(archiveToolId);
    const results = transcript.messages.filter(entry => entry.message.type === 'tool-result'
      && parseGarconScriptResultContent(entry.message.content) !== null);
    const updates = transcript.messages.filter(entry => entry.message.type === 'garcon-script-update');
    const liveResults = results.filter(entry => entry.message.type === 'tool-result' && entry.message.toolId === liveToolId);
    const archiveResults = results.filter(entry => entry.message.type === 'tool-result' && entry.message.toolId === archiveToolId);
    const liveUpdates = updates.filter(entry => entry.message.type === 'garcon-script-update' && entry.message.toolId === liveToolId);
    const archiveUpdates = updates.filter(entry => entry.message.type === 'garcon-script-update' && entry.message.toolId === archiveToolId);
    expect(liveResults).toHaveLength(1);
    expect(archiveResults).toHaveLength(1);
    expect(liveUpdates).toHaveLength(1);
    expect(archiveUpdates).toHaveLength(1);
    const liveResult = liveResults[0]!;
    const archiveResult = archiveResults[0]!;
    const liveUpdate = liveUpdates[0]!;
    const archiveUpdate = archiveUpdates[0]!;
    if (liveResult.message.type !== 'tool-result' || archiveResult.message.type !== 'tool-result'
      || liveUpdate.message.type !== 'garcon-script-update'
      || archiveUpdate.message.type !== 'garcon-script-update') {
      throw new Error('Missing typed watch evidence');
    }
    expect(parseGarconScriptResultContent(liveResult.message.content)).toMatchObject({
      type: 'garcon-script-result', requestViewId: viewId, requestOrdinal: liveUse.ordinal,
      status: 'ok', returnKind: 'value',
    });
    expect(parseGarconScriptResultContent(archiveResult.message.content)).toMatchObject({
      type: 'garcon-script-result', requestViewId: viewId, requestOrdinal: archiveUse.ordinal,
      status: 'ok', returnKind: 'value',
    });
    expect(liveUpdate.message).toMatchObject({
      type: 'garcon-script-update', toolId: liveToolId, updateId: 'watch:0', kind: 'watch',
      status: 'error', code: 'WATCH_MEMBER_FAILED', count: 3,
      requestViewId: viewId, requestOrdinal: liveUse.ordinal,
    });
    expect(archiveUpdate.message).toMatchObject({
      type: 'garcon-script-update', toolId: archiveToolId, updateId: 'watch:0', kind: 'watch',
      status: 'error', code: 'WATCH_MEMBER_FAILED', count: 3,
      requestViewId: viewId, requestOrdinal: archiveUse.ordinal,
    });
    expect(liveUse.ordinal).toBeLessThan(liveResult.ordinal);
    expect(liveResult.ordinal).toBeLessThan(liveUpdate.ordinal);
    expect(liveUpdate.ordinal).toBeLessThan(archiveUse.ordinal);
    expect(archiveUse.ordinal).toBeLessThan(archiveResult.ordinal);
    expect(archiveResult.ordinal).toBeLessThan(archiveUpdate.ordinal);
    for (const updateMessage of [liveUpdate.message, archiveUpdate.message]) {
      const evidence = JSON.stringify(updateMessage);
      for (const privateFragment of [
        '<garcon-script', 'Synthetic slow task', 'Synthetic fast task', 'Synthetic failing task',
        'First answer', 'Second answer', 'watch_id', '"turns"', '"value"', '"effects"',
        first.chat_id, first.turn_id, second.chat_id, second.turn_id, third.chat_id, third.turn_id,
      ]) {
        expect(evidence).not.toContain(privateFragment);
      }
    }
    expect(callbackIds()).toEqual([live.watchId, archive.watchId]);
  }, { prepareControllerWorkspace });
}, 90_000);

test('Python refuses unsupported steering without queueing and retirement revokes replies after restore', async () => {
  await withIntegrationFixture('script-child-retirement', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = delegation(fixture);
    const child = acceptedTurn(await run('return start_chat(prompt="Synthetic assignment", script_permissions={"mode":"executor"})'));
    const chatId = child.chat_id;
    expect((await client.waitForTurnTerminal(chatId, child.turn_id)).type).toBe('agent-run-finished');
    const held = openAi.holdNext({ lastUserText: '界'.repeat(4500) });
    const resumed = acceptedTurn(await run(`return resume_chat("${chatId}", prompt="界" * 4500, allow_steer=True)`));
    expect(resumed).toMatchObject({ chat_id: chatId, delivery: 'started' });
    await withTimeout(held.received, 15_000, () => 'Missing resumed child request');
    expect(await run(`return resume_chat("${chatId}", "Synthetic busy input")`)).toMatchObject({
      status: 'error', error: { function: 'resume_chat', code: 'CHILD_COMMAND_REFUSED' },
      effects: [{ kind: 'resume_chat', status: 'rejected' }],
    });
    expect(await run(`return resume_chat("${chatId}", "Synthetic busy input", allow_steer=True)`)).toMatchObject({
      status: 'error', error: { function: 'resume_chat', code: 'BUSY' },
      effects: [{ kind: 'resume_chat', status: 'rejected' }],
    });
    expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
    expect(await run(`return retire_child("${chatId}")`)).toMatchObject({
      status: 'error', error: { function: 'retire_child', code: 'CHILD_COMMAND_REFUSED' }, effects: [],
    });
    expect(held.releaseText('Synthetic follow-up complete')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, resumed.turn_id)).type).toBe('agent-run-finished');

    async function reply(body: string) {
      const content = `Synthetic report request for ${body}`;
      const request = openAi.holdNext({ lastUserText: content });
      const turn = await client.runDirectChat({ chatId, content, agent: fixture.directAgents.openAi });
      await withTimeout(request.received, 15_000, () => 'Missing child report request');
      return completeScript(fixture, chatId, turn.turnId, request, `return reply_parent(body="${body}")`);
    }

    const sent = await reply('Synthetic active report');
    expect(sent).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
    const replyTurnId = (sent.value as { turn_id: string }).turn_id;
    expect(typeof replyTurnId).toBe('string');
    expect((await client.waitForTurnTerminal(parent, replyTurnId)).type).toBe('agent-run-finished');
    expect(openAi.requests().some(request => request.lastUserText.includes('Synthetic active report')
      && request.lastUserText.includes(chatId))).toBe(true);
    expect(await run(`return retire_child("${chatId}")`)).toMatchObject({ status: 'ok', value: { chat_id: chatId } });
    expect((await client.listChats()).sessions.find(chat => chat.id === chatId)).toMatchObject({ isArchived: true });
    expect(await client.put('/api/v1/chats/archive', { chatId, isArchived: false })).toMatchObject({
      success: true, chatId, orderGroup: 'normal',
    });
    expect(await reply('Synthetic revoked report')).toMatchObject({
      status: 'error', error: { function: 'reply_parent', code: 'DELIVERY_REFUSED' }, effects: [],
    });
    expect(openAi.requests().some(request => request.lastUserText.includes('Synthetic revoked report')
      && request.lastUserText.includes(chatId))).toBe(false);
  }, { prepareControllerWorkspace });
}, 90_000);

test('a delegated launch can narrow executor rules but cannot restore a denied action', async () => {
  await withIntegrationFixture('script-launch-restrictions', async fixture => {
    const { run } = delegation(fixture);
    const prompt = 'Synthetic restricted child';
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const child = acceptedTurn(await run(
      `return start_chat(prompt="${prompt}", script_permissions={"mode":"custom","rules":{"chat_id":"deny","send_message":"allow"}})`,
    ));
    await withTimeout(held.received, 15_000, () => 'Missing restricted child turn');
    const result = await completeScript(fixture, child.chat_id, child.turn_id, held, 'return chat_id()');
    expect(result).toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });
    const path = `/api/v1/chats/script-permissions?chatId=${child.chat_id}`;
    expect(await fixture.client.get(path)).toMatchObject({
      effective: { chat_id: { value: 'deny' }, send_message: { value: 'deny' } },
    });
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok' });
  }, { prepareControllerWorkspace });
}, 60_000);

for (const archive of [false, true]) {
  test(`Python watch_turns receives a child's reply_parent report before its notice (archive=${archive})`, async () => {
    await withIntegrationFixture(`script-report-before-watch-${archive}`, async fixture => {
      const { client, fakeProviders: { openAi } } = fixture;
      const { parent, run } = delegation(fixture);
      const suffix = archive ? 'archive' : 'deliver';
      const childPrompt = `Synthetic ${suffix} child task prompt`;
      const reportBody = `Synthetic ${suffix} child report body`;
      const childRequest = openAi.holdNext({ lastUserText: childPrompt });
      const child = acceptedTurn(await run(
        `return start_chat(prompt=${JSON.stringify(childPrompt)}, script_permissions={"mode":"executor"})`,
      ));
      await withTimeout(childRequest.received, 15_000, () => 'Missing initial child model request');

      const receipt = await run(
        `return watch_turns(turns=${JSON.stringify([{ chat_id: child.chat_id, turn_id: child.turn_id }])}, archive=${archive ? 'True' : 'False'})`,
      );
      expect(receipt.status).toBe('ok');
      const watchId = (receipt.value as { watch_id: string }).watch_id;

      const reportHold = openAi.holdNext({
        matchesLastUserText: text => text.startsWith(`Reply from child chat ${child.chat_id}:`) && text.includes(reportBody),
      });
      const noticeHold = openAi.holdNext({
        matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes(watchId) && text.includes('"turns"'),
      });

      expect(childRequest.releaseText([
        '<garcon-script>',
        'sum(range(50000))',
        `reply_parent(body=${JSON.stringify(reportBody)})`,
        '</garcon-script>',
      ].join('\n'))).toBe(true);

      const first = await withTimeout(
        Promise.race([
          reportHold.received.then(() => 'report'),
          noticeHold.received.then(() => 'notice'),
        ]),
        15_000,
        () => 'Neither child report nor watch notice reached the idle parent',
      );
      expect(first).toBe('report');

      const reportCursor = client.markEvents();
      expect(reportHold.releaseText('Synthetic parent consumed report')).toBe(true);
      expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: reportCursor })).type).toBe('agent-run-finished');

      const noticeRequest = await withTimeout(noticeHold.received, 15_000, () => 'Missing watch notice after child report');
      expect(resultFromModelInput(noticeRequest.lastUserText)).toMatchObject({
        status: 'ok',
        value: {
          watch_id: watchId,
          turns: [{
            chat_id: child.chat_id,
            turn_id: child.turn_id,
            status: 'completed',
            ...(archive ? { archive_status: 'archived' } : {}),
          }],
        },
      });

      const noticeCursor = client.markEvents();
      expect(noticeHold.releaseText('Synthetic parent consumed notice')).toBe(true);
      expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: noticeCursor })).type).toBe('agent-run-finished');

      const parentDeliveries = openAi.requests()
        .map(request => request.lastUserText)
        .filter(text => text.startsWith(`Reply from child chat ${child.chat_id}:`)
          || (text.startsWith('<garcon-script-result>') && text.includes(watchId) && text.includes('"turns"')));
      expect(parentDeliveries).toHaveLength(2);
      expect(parentDeliveries[0]).toContain(reportBody);

      const childRequests = openAi.requests()
        .filter(request => request.body.messages.some(message => message.role === 'user' && message.content === childPrompt));
      expect(childRequests).toHaveLength(1);
      expect(childRequests[0]!.lastUserText).toBe(childPrompt);

      const { sessions } = await client.listChats();
      expect(sessions.find(chat => chat.id === child.chat_id)).toMatchObject({ isArchived: archive });
    }, { prepareControllerWorkspace });
  }, 90_000);
}
