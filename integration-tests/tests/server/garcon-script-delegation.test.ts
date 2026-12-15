import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  ChatPreambleSelectionTargetResponse,
  UpdateChatPreambleSelectionResponse,
} from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withTimeout } from '../../support/deferred.js';
import { directScriptRunner } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

function delegation(fixture: IntegrationFixture) {
  const parent = fixture.newChatId();
  const execute = directScriptRunner(fixture, parent);
  const run = (source: string) => execute(sequence => ({
    content: `Synthetic delegation request ${sequence}`,
    source,
    missingRequest: `Missing request for ${source}`,
    missingResult: `Missing result for ${source}`,
    malformedResult: `Malformed result for ${source}`,
  }));
  return { parent, run };
}

async function prepareControllerWorkspace({ workspace }: { workspace: string }) {
  await seedCurrentWorkspace(workspace);
  await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
    scriptPermissions: {
      scriptsEnabled: true,
      scriptDefaults: { retire_child: 'allow', send_message: 'deny' },
      localScriptLimits: { allowWorkspaceReads: false },
      cliDefaults: { rules: {}, scope: 'this-executor' },
    },
  }));
}

function acceptedTurn(result: Record<string, unknown>) {
  expect(result.status).toBe('ok');
  const turn = result.value as { chat_id: string; turn_id: string; delivery?: string };
  expect(typeof turn.chat_id).toBe('string');
  expect(typeof turn.turn_id).toBe('string');
  return turn;
}

function scriptResult(text: string) {
  const match = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(text);
  if (!match) throw new Error('Missing synthetic script result envelope');
  return JSON.parse(match[1]) as Record<string, unknown>;
}

test('Python preserves an ordered live watch across a Markdown selection change and archives settled siblings', async () => {
  await withIntegrationFixture('script-watch-completed', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = delegation(fixture);
    const slow = openAi.holdNext({ lastUserText: 'Synthetic slow task' });
    const failed = await run([
      'persist["slow"] = start_chat({"prompt": "Synthetic slow task", "ref": "slow"})',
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
    const second = acceptedTurn(await run('return start_chat({"prompt": "Synthetic fast task"})'));
    await withTimeout(fast.received, 15_000, () => 'Missing fast child request');
    const failing = openAi.holdNext({ lastUserText: 'Synthetic failing task' });
    const third = acceptedTurn(await run('return start_chat({"prompt": "Synthetic failing task"})'));
    await withTimeout(failing.received, 15_000, () => 'Missing failing child request');

    function isAggregate(text: string) {
      return text.startsWith('<garcon-script-result>') && text.includes('"turns":');
    }

    function callbackIds() {
      return openAi.requests().filter(request => isAggregate(request.lastUserText))
        .map(request => (scriptResult(request.lastUserText).value as { watch_id: string }).watch_id);
    }

    async function registerWatch(source: string) {
      const callback = openAi.holdNext({ matchesLastUserText: isAggregate });
      const receipt = await run(source);
      expect(receipt.status).toBe('ok');
      const watchId = (receipt.value as { watch_id: string }).watch_id;
      expect(typeof watchId).toBe('string');
      async function receive() {
        const aggregate = await withTimeout(callback.received, 15_000, () => 'Missing watch callback');
        const result = scriptResult(aggregate.lastUserText);
        expect(result).toMatchObject({ status: 'ok', value: { watch_id: watchId } });
        const afterIndex = client.markEvents();
        expect(callback.releaseText('Synthetic collection received')).toBe(true);
        expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex })).type).toBe('agent-run-finished');
        return result.value;
      }
      return { watchId, receive };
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

    const live = await registerWatch(`return watch_turns(${JSON.stringify([first, second, third])})`);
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
      `page = get_turn(${args}, {"limit_bytes": 5})`,
      `return [page, get_turn(${args}, {"offset": page["next_offset"]})]`,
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
    const archive = await registerWatch(`return watch_turns(${settled}, {"ref": "synthetic-batch", "archive": True})`);
    expect(archive.watchId).not.toBe(live.watchId);
    expect(await archive.receive()).toMatchObject({
      ref: 'synthetic-batch',
      turns: [fastResult, failedResult, slowResult].map(result => ({ ...result, archive_status: 'archived' })),
    });
    const { sessions } = await client.listChats();
    for (const child of [first, second, third]) {
      expect(sessions.find(chat => chat.id === child.chat_id)).toMatchObject({ isArchived: true });
    }
    expect(callbackIds()).toEqual([live.watchId, archive.watchId]);
  }, { prepareControllerWorkspace });
}, 90_000);

test('Python refuses unsupported steering without queueing and retirement revokes replies after restore', async () => {
  await withIntegrationFixture('script-child-retirement', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = delegation(fixture);
    const child = acceptedTurn(await run('return start_chat({"prompt": "Synthetic assignment"})'));
    const chatId = child.chat_id;
    expect((await client.waitForTurnTerminal(chatId, child.turn_id)).type).toBe('agent-run-finished');
    const held = openAi.holdNext({ lastUserText: 'Synthetic follow-up' });
    const resumed = acceptedTurn(await run(`return resume_chat("${chatId}", "Synthetic follow-up", {"allow_steer": True})`));
    expect(resumed).toMatchObject({ chat_id: chatId, delivery: 'started' });
    await withTimeout(held.received, 15_000, () => 'Missing resumed child request');
    expect(await run(`return resume_chat("${chatId}", "Synthetic busy input", {"allow_steer": True})`)).toMatchObject({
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
      const result = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      const turn = await client.runDirectChat({ chatId, content, agent: fixture.directAgents.openAi });
      await withTimeout(request.received, 15_000, () => 'Missing child report request');
      expect(request.releaseText(`<garcon-script>return reply_parent("${body}")</garcon-script>`)).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
      const response = await withTimeout(result.received, 15_000, () => 'Missing reply_parent result');
      const afterIndex = client.markEvents();
      expect(result.releaseText('Synthetic report acknowledged')).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex })).type).toBe('agent-run-finished');
      return scriptResult(response.lastUserText);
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
