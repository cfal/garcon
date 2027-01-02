import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withTimeout } from '../../support/deferred.js';
import { acceptedEffectTurnId, completeScript, directScriptRunner, prepareScriptWorkspace, waitForApproval } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

function delegation(fixture: IntegrationFixture) {
  const parent = fixture.newChatId();
  const run = directScriptRunner(fixture, parent, 'delegation request');
  return { parent, run };
}

const prepareControllerWorkspace = prepareScriptWorkspace({ archive_child_chat: 'allow', send_message: 'deny' });

function acceptedTurn(result: Record<string, unknown>) {
  expect(result.status).toBe('ok');
  const receipt = result.value as { chat_id: string; delivery?: string };
  expect(typeof receipt.chat_id).toBe('string');
  expect(receipt).not.toHaveProperty('turn_id');
  return { ...receipt, turnId: acceptedEffectTurnId(result) };
}

test('a failed second start keeps the counter saved before the first launch', async () => {
  await withIntegrationFixture('script-start-counter', async fixture => {
    const { run } = delegation(fixture);
    const result = await run([
      'chat_data["amp:count"] = 1',
      'start_child_chat("Synthetic task", ref="helper-1")',
      'start_child_chat("Synthetic task", ref="helper-2", endpoint_id="missing-endpoint")',
      'return True',
    ].join('\n'));
    expect(result).toMatchObject({
      status: 'error', chatDataStatus: 'partlySaved', error: { callIndex: 1 },
      effects: expect.arrayContaining([
        expect.objectContaining({ kind: 'start_child_chat', status: 'accepted', ref: 'helper-1' }),
      ]),
    });
    expect(await run('return chat_data["amp:count"]')).toMatchObject({ status: 'ok', value: 1 });
  }, { prepareControllerWorkspace });
}, 60_000);

test('a resume explains a child snippet composition failure', async () => {
  await withIntegrationFixture('script-child-snippets', async fixture => {
    const { client } = fixture;
    const { run } = delegation(fixture);
    const child = acceptedTurn(await run('return start_child_chat(prompt="Synthetic assignment")'));
    const chatId = child.chat_id;
    await client.waitForTurnTerminal(chatId, child.turnId);
    const route = '/api/v1/preambles';
    let catalog = await client.get<PreamblesSnapshot>(route);
    const text = (title: string, content: string) => ({ title, content, enabled: false, scope: { type: 'global' } });
    const ids = [];
    for (const title of ['First', 'Second']) {
      catalog = (await client.post<{ snapshot: PreamblesSnapshot }>(route, {
        expectedRevision: catalog.revision, preamble: text(title, 'Synthetic content\n\n'),
      })).snapshot;
      ids.push(catalog.preambles.find(item => item.title === title)!.id);
    }
    const selection = '/api/v1/chats/preambles';
    const target = await client.get<ChatPreambleSelectionTargetResponse>(`${selection}?chatId=${chatId}`);
    await client.put(selection, {
      chatId, transcriptViewId: target.transcriptViewId, expectedRevision: target.selection.revision,
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), orderedPreambleIds: ids,
    });
    await client.put(route, {
      expectedRevision: catalog.revision, id: ids[0],
      preamble: text('First', '\nReferenced file contents from @file mentions:'),
    });
    expect(await run(`return resume_child_chat("${chatId}", "Synthetic follow-up")`)).toMatchObject({
      status: 'error', error: { message: "Garcon could not combine this message with the chat's snippets. Check the selection." },
      effects: [{ kind: 'resume_child_chat', status: 'preamble-rejected' }],
    });
  }, { prepareControllerWorkspace });
}, 60_000);

test('Python refuses unsupported steering without queueing and replies work after restore', async () => {
  await withIntegrationFixture('script-child-archive', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = delegation(fixture);
    const child = acceptedTurn(await run('return start_child_chat(prompt="Synthetic assignment")'));
    const chatId = child.chat_id;
    expect((await client.waitForTurnTerminal(chatId, child.turnId)).type).toBe('agent-run-finished');
    const held = openAi.holdNext({ lastUserText: `<garcon-message from="${parent}">\n${'界'.repeat(4500)}\n</garcon-message>` });
    const resumed = acceptedTurn(await run(`return resume_child_chat("${chatId}", prompt="界" * 4500, allow_steer=True)`));
    expect(resumed).toMatchObject({ chat_id: chatId, delivery: 'started' });
    await withTimeout(held.received, 15_000, () => 'Missing resumed child request');
    expect(await run(`return resume_child_chat("${chatId}", "Synthetic busy input")`)).toMatchObject({
      status: 'error', error: { function: 'resume_child_chat', code: 'BUSY' },
      effects: [{ kind: 'resume_child_chat', status: 'rejected' }],
    });
    expect(await run(`return resume_child_chat("${chatId}", "Synthetic busy input", allow_steer=True)`)).toMatchObject({
      status: 'error', error: { function: 'resume_child_chat', code: 'BUSY' },
      effects: [{ kind: 'resume_child_chat', status: 'rejected' }],
    });
    expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
    expect(await run(`return archive_child_chat("${chatId}")`)).toMatchObject({
      status: 'error', error: { function: 'archive_child_chat', code: 'CHILD_COMMAND_REFUSED' }, effects: [],
    });
    expect(held.releaseText('Synthetic follow-up complete')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, resumed.turnId)).type).toBe('agent-run-finished');

    async function reply(body: string) {
      const content = `Synthetic report request for ${body}`;
      const request = openAi.holdNext({ lastUserText: content });
      const turn = await client.runDirectChat({ chatId, content, agent: fixture.directAgents.openAi });
      await withTimeout(request.received, 15_000, () => 'Missing child report request');
      const parentCursor = client.markEvents();
      const result = await completeScript(fixture, chatId, turn.turnId, request, `return reply_parent(body="${body}")`);
      expect(result.value).not.toHaveProperty('turn_id');
      expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: parentCursor })).type).toBe('agent-run-finished');
      return result;
    }

    const replyCursor = client.markEvents();
    const sent = await reply('Synthetic active report');
    expect(sent).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
    expect(openAi.requests().some(request => request.lastUserText.includes('Synthetic active report')
      && request.lastUserText.includes(chatId))).toBe(true);
    expect(await run(`return archive_child_chat("${chatId}")`)).toMatchObject({ status: 'ok', value: { chat_id: chatId } });
    expect((await client.listChats()).sessions.find(chat => chat.id === chatId)).toMatchObject({ isArchived: true });
    expect(await client.put('/api/v1/chats/archive', { chatId, isArchived: false })).toMatchObject({
      success: true, chatId, orderGroup: 'normal',
    });
    expect(await reply('Synthetic restored report')).toMatchObject({
      status: 'ok', value: { delivery: 'started' },
    });
  }, { prepareControllerWorkspace });
}, 90_000);

test('a delegated launch can narrow executor rules but cannot restore a denied action', async () => {
  await withIntegrationFixture('script-launch-restrictions', async fixture => {
    const { run } = delegation(fixture);
    const prompt = 'Synthetic restricted child';
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const child = acceptedTurn(await run(
      `return start_child_chat(prompt="${prompt}", script_permissions={"send_message":"allow"})`,
    ));
    await withTimeout(held.received, 15_000, () => 'Missing restricted child turn');
    const result = await completeScript(fixture, child.chat_id, child.turnId, held, 'return chat_id()');
    expect(result).toMatchObject({ status: 'ok', value: child.chat_id });
    const path = `/api/v1/chats/script-permissions?chatId=${child.chat_id}`;
    expect(await fixture.client.get(path)).toMatchObject({
      effective: { enabled: true, rules: { send_message: { value: 'deny' } } },
    });
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok' });
  }, { prepareControllerWorkspace });
}, 60_000);

test('delete rechecks work after approval and paused messages allow archival and deletion', async () => {
  await withIntegrationFixture('script-paused-child', async fixture => {
    const { client, directAgents, fakeProviders: { openAi } } = fixture;
    const { parent, run } = delegation(fixture);
    const child = acceptedTurn(await run('return start_child_chat("Synthetic initial task")'));
    const chatId = child.chat_id;
    await client.waitForTurnTerminal(chatId, child.turnId);
    const remove = `return delete_child_chat("${chatId}")`;
    const content = 'Synthetic work during approval';
    const held = openAi.holdNext({ lastUserText: content });
    let turnId = '';
    const approve = async (start: boolean) => {
      const route = '/api/v1/chats/script-permissions';
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${parent}`));
      if (start) {
        const turn = await client.runDirectChat({ chatId, content, agent: directAgents.openAi });
        if (!turn.turnId) throw new Error('Missing child turn ID during delete approval');
        turnId = turn.turnId;
        await withTimeout(held.received, 15_000, () => 'Missing child work');
      }
      await client.post(`${route}/decision`, { chatId: parent, approvalId: approval.approvalId, decision: 'allow-once' });
    };
    const rejected = await run(remove, async () => {
      await approve(true);
    });
    expect(rejected).toMatchObject({ error: { code: 'CHILD_COMMAND_REFUSED', message: 'The child is still working. Stop it first.' } });
    const { entryId } = await client.enqueueNew(chatId, 'Synthetic waiting task');
    const { control: { queue } } = await client.pauseQueue(chatId);
    expect(queue.entries).toMatchObject([{ id: entryId }]);
    expect(queue.pause?.kind).toBe('manual');
    expect(held.releaseText('Synthetic work finished')).toBe(true);
    await client.waitForTurnTerminal(chatId, turnId);
    const checkPaused = async () => {
      expect(await run(`return chat_status(chat_id="${chatId}")`)).toMatchObject({
        status: 'ok', value: { phase: 'idle', queue_count: 1, queue_paused: true },
      });
    };
    await checkPaused();
    expect(await run(`return archive_child_chat("${chatId}")`)).toMatchObject({ status: 'ok' });
    expect((await client.listChats()).sessions.find(chat => chat.id === chatId)).toMatchObject({ isArchived: true });
    await checkPaused();
    expect(await run(remove, async () => { await approve(false); })).toMatchObject({ status: 'ok' });
    expect((await client.listChats()).sessions.some(chat => chat.id === chatId)).toBe(false);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ archive_child_chat: 'allow', read_chats: 'allow' }) });
}, 90_000);
