import { expect, test } from 'bun:test';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import {
  allowWorkspaceReads, completeScript, prepareScriptWorkspace, resultFromModelInput, waitForApproval,
} from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

type Turn = { chat_id: string; turn_id: string };
const prepareControllerWorkspace = prepareScriptWorkspace({ retire_child: 'allow', send_message: 'deny' });
const prepareCaptainWorkspace = prepareScriptWorkspace({
  list_chats: 'allow', search_transcripts: 'allow', read_chat: 'allow', read_chat_details: 'allow',
  chat_status: 'allow', discover_agents: 'allow', export_chat: 'allow', manage_chats: 'allow',
  retire_child: 'allow', send_message: 'deny', start_chat: 'allow',
});

async function bundled(fixture: IntegrationFixture, titles: string[]) {
  const { client, fakeProviders: { openAi } } = fixture;
  const { preambles } = await client.get<PreamblesSnapshot>('/api/v1/preambles');
  const orderedPreambleIds = titles.map(title => {
    const entry = preambles.find(item => item.title === title);
    if (!entry?.script) throw new Error(`Missing bundled script: ${title}`);
    expect(entry.enabled).toBe(false);
    return entry.id;
  });
  const parent = fixture.newChatId();
  let sequence = 0;
  async function run(source: string, pending?: () => Promise<void>) {
    const content = `Synthetic request ${++sequence}`;
    const request = openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
    const input = { chatId: parent, content, agent: fixture.directAgents.openAi };
    const turn = sequence === 1
      ? await client.startDirectChat({ ...input, projectPath: fixture.executionDirs.project, orderedPreambleIds })
      : await client.runDirectChat(input);
    const { lastUserText } = await withTimeout(request.received, 15_000, () => 'Missing parent request');
    if (sequence === 1) {
      if (titles.includes('Garcon: Manager')) {
        expect(lastUserText).toContain('garcon_manager_init()');
        expect(lastUserText).toContain('add_agent(label, task, *, role=');
        expect(lastUserText).toContain('describe_agent(label, description)');
        expect(lastUserText).toContain('watch_agents(labels, *, ref=...)');
        expect(lastUserText).toContain('read_agent_turn(label, *, turn_id=..., offset=..., max_pages=...)');
        expect(lastUserText).toContain('discover_agents()');
      }
      if (titles.includes('Garcon: Amp')) {
        expect(lastUserText).toContain('consult(batch, task, *, roles=');
        expect(lastUserText).toContain('review_diff(batch, task, *, archive=');
        expect(lastUserText).toContain('read_answer(child_id, accepted_turn, *, offset=..., max_pages=...)');
      }
      if (titles.includes('Garcon: Captain')) {
        expect(lastUserText).toContain('find_chats(filter=..., *, limit=..., offset=..., max_pages=...)');
        expect(lastUserText).toContain('search_chats(query, *, filter=..., sort=..., limit=..., offset=..., snippet_limit=..., verify=..., before=..., after=..., include=...)');
        expect(lastUserText).toContain('inspect_chat(target_id, *, limit=..., include=...)');
        expect(lastUserText).toContain('read_turn(target_id, turn_id, *, offset=..., max_pages=...)');
        expect(lastUserText).toContain('export_transcript(target_id, *, output_format=..., exclude=..., cursor=..., max_pages=...)');
      }
      expect(lastUserText).not.toContain('message_manager(body)');
    }
    return completeScript(fixture, parent, turn.turnId, request, source, pending);
  }
  return { parent, run };
}

test('Bundled Manager recovers a launch, applies role prompts, exchanges messages and retires members', async () => {
  await withIntegrationFixture('bundled-manager', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = await bundled(fixture, ['Garcon: Manager']);
    const opening = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Synthetic review task') });
    const failed = await run(
      'add_agent("review", task="Synthetic review task", role="review", description="Own diff review")\nreturn 1 / 0',
    );
    expect(failed).toMatchObject({ status: 'error', error: { code: 'RUNTIME' } });
    const { lastUserText } = await withTimeout(opening.received, 15_000, () => 'Missing member launch');
    expect(lastUserText).toContain('# Review');
    expect(lastUserText).toContain('Responsibility: Own diff review');
    expect(lastUserText).toContain('message_manager(body)');
    expect(lastUserText).not.toContain('garcon_manager_init');
    const roster = await run('return garcon_manager_init()');
    expect(roster.status).toBe('ok');
    const member = (roster.value as { members: { review: { chat_id: string; turn_id: string; role: string; description: string } } }).members.review;
    const child = member.chat_id;
    expect(member.turn_id).toBeTruthy();
    expect(member).toMatchObject({ role: 'unknown', description: '' });
    expect(await run('return describe_agent("review", "Checking rollout")')).toMatchObject({
      status: 'ok', value: { label: 'review', member: { chat_id: child, role: 'unknown', description: 'Checking rollout' } },
    });
    const listing = await run('return list_children()');
    const items = (listing.value as { items: (Turn & { ref: string })[] }).items;
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ chat_id: child, ref: 'team-review' });
    expect(await run('return discover_agents()')).toMatchObject({
      status: 'ok', value: { rostered: [{ label: 'review', chat_id: child, ref: 'team-review' }], unregistered: [] },
    });
    expect(await run('return add_agent("review", "Duplicate")')).toMatchObject({
      status: 'ok', value: { error: 'Already assigned', chat_id: child },
    });
    const delivery = openAi.holdNext({ matchesLastUserText: text => text.includes('Synthetic findings') });
    const receipt = await completeScript(fixture, child, items[0].turn_id, opening, 'return message_manager("Synthetic findings")');
    expect(receipt).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
    expect((await withTimeout(delivery.received, 15_000, () => 'Missing member reply')).lastUserText).toContain(child);
    delivery.releaseText('Received.');
    await client.waitForTurnTerminal(parent, (receipt.value as { turn_id: string }).turn_id);
    const followup = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Synthetic follow-up') });
    const resume = await run('return message_team("review", "Synthetic follow-up")');
    expect(resume).toMatchObject({ status: 'ok', value: { delivery: 'started', chat_id: child } });
    await withTimeout(followup.received, 15_000, () => 'Missing follow-up');
    followup.releaseText('Review complete.');
    await client.waitForTurnTerminal(child, (resume.value as Turn).turn_id);
    expect(await run('return remove_agent("review")')).toMatchObject({ status: 'ok', value: { chat_id: child } });
    expect((await run('return garcon_manager_init()')).value).toEqual({ members: {} });
    expect((await client.listChats()).sessions.find(chat => chat.id === child)?.isArchived).toBe(true);
  }, { prepareControllerWorkspace });
}, 90_000);

test('Bundled Amp delivers full role prompts, collects ordered answers, supports diff reviews and pages text', async () => {
  await withIntegrationFixture('bundled-amp', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = await bundled(fixture, ['Garcon: Manager', 'Garcon: Amp']);
    expect(await run('return consult("bad", "Synthetic task", roles=["oracle", "unknown"])')).toMatchObject({
      status: 'ok', value: { error: 'Unknown or repeated specialist' }, effects: [],
    });
    const hold = (heading: string, task: string) => openAi.holdNext({
      matchesLastUserText: text => text.startsWith(`# Assignment\n\n${task}\n\n---\n\n`) && text.includes(heading),
    });
    const oracle = hold('# Oracle', 'Synthetic consultation');
    const finder = hold('# Finder', 'Synthetic consultation');
    const launch = await run('return consult("audit", task="Synthetic consultation", roles=["oracle", "finder"])');
    expect(launch).toMatchObject({ status: 'ok', value: { roles: ['oracle', 'finder'] } });
    const { turns, watch_id } = launch.value as { turns: Turn[]; watch_id: string };
    expect(turns).toHaveLength(2);
    expect(turns[0].chat_id).not.toBe(turns[1].chat_id);
    const briefs = await withTimeout(Promise.all([oracle.received, finder.received]), 15_000, () => 'Missing consultation');
    for (const brief of briefs) expect(brief.lastUserText).not.toContain('garcon_manager_init');
    const aggregate = openAi.holdNext({
      matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes(watch_id),
    });
    finder.releaseText('Synthetic retrieval');
    await client.waitForTurnTerminal(turns[1].chat_id, turns[1].turn_id);
    const answer = '界'.repeat(4500);
    oracle.releaseText(answer);
    const { lastUserText } = await withTimeout(aggregate.received, 15_000, () => 'Missing aggregate');
    expect(resultFromModelInput(lastUserText)).toMatchObject({
      status: 'ok', value: { watch_id, ref: 'audit', turns: [
        { ...turns[0], status: 'completed', archive_status: 'archived', next_offset: 480 },
        { ...turns[1], status: 'completed', archive_status: 'archived', text: 'Synthetic retrieval' },
      ] },
    });
    const cursor = client.markEvents();
    aggregate.releaseText('Received both.');
    await client.waitForTurnTerminal(parent, undefined, { afterIndex: cursor });
    const args = [turns[0].chat_id, turns[0].turn_id].map(value => JSON.stringify(value)).join(', ');
    const full = (await run(`return read_answer(${args})`)).value as { text: string; next_offset?: number };
    expect(full.text).toBe(answer);
    expect(full.next_offset).toBeUndefined();
    const first = (await run(`return read_answer(${args}, max_pages=1)`)).value as { text: string; next_offset: number };
    expect(first.next_offset).toBe(4095);
    const last = (await run(`return read_answer(${args}, offset=${first.next_offset})`)).value as { text: string; next_offset?: number };
    expect(first.text + last.text).toBe(answer);
    expect(last.next_offset).toBeUndefined();

    const reviewHold = openAi.holdNext({
      matchesLastUserText: text => text.startsWith('# Assignment\n\nReview staged diff\n\n---\n\n')
        && text.includes('# Oracle') && text.includes('# Completed-diff review protocol'),
    });
    const reviewLaunch = await run('return review_diff("rev1", "Review staged diff")');
    expect(reviewLaunch).toMatchObject({ status: 'ok', value: { roles: ['oracle'] } });
    const reviewData = reviewLaunch.value as { turns: Turn[]; watch_id: string };
    const reviewPrompt = await withTimeout(reviewHold.received, 15_000, () => 'Missing diff review');
    expect(reviewPrompt.lastUserText).toContain('# Assignment\n\nReview staged diff\n\n---\n\n');
    expect(reviewPrompt.lastUserText).toContain('# Oracle');
    expect(reviewPrompt.lastUserText).toContain('# Completed-diff review protocol');
    const reviewCallback = openAi.holdNext({
      matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes(reviewData.watch_id),
    });
    reviewHold.releaseText('No actionable defects.');
    const reviewResult = await withTimeout(reviewCallback.received, 15_000, () => 'Missing review callback');
    expect(resultFromModelInput(reviewResult.lastUserText)).toMatchObject({
      status: 'ok', value: { watch_id: reviewData.watch_id, ref: 'rev1', turns: [
        { ...reviewData.turns[0], status: 'completed', archive_status: 'archived', text: 'No actionable defects.' },
      ] },
    });
    const afterReview = client.markEvents();
    reviewCallback.releaseText('Review noted.');
    await client.waitForTurnTerminal(parent, undefined, { afterIndex: afterReview });
    expect((await run('return garcon_manager_init()')).value).toEqual({ members: {} });
  }, { prepareControllerWorkspace });
}, 90_000);

test('Bundled Amp approval previews show the assignment before the role protocol', async () => {
  await withIntegrationFixture('bundled-amp-approval', async fixture => {
    const { client } = fixture;
    const { parent, run } = await bundled(fixture, ['Garcon: Amp']);
    const policyRoute = '/api/v1/chats/script-permissions';
    const taskMarker = 'Synthetic approval task marker';
    const result = await run(`return consult("preview", "${taskMarker}")`, async () => {
      const pending = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${policyRoute}?chatId=${parent}`));
      expect(pending.operation.summary).toBe('Start a delegated child');
      const preview = pending.operation.details.find(detail => detail.includes(taskMarker));
      expect(preview).toBeDefined();
      expect(preview?.startsWith(`# Assignment\n\n${taskMarker}\n\n---\n\n`)).toBeTrue();
      await client.post(`${policyRoute}/decision`, {
        chatId: parent, approvalId: pending.approvalId, decision: 'deny',
      });
    });
    expect(result).toMatchObject({
      status: 'error', effects: [], error: { function: 'start_chat', code: 'USER_DENIED' },
    });
    expect((await client.listChats()).sessions.filter(chat => chat.parentChatId === parent)).toEqual([]);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ retire_child: 'allow', send_message: 'deny', start_chat: 'ask' }) });
}, 90_000);

test('Bundled Manager watches settled members, reads multi-page turns and supports multiple roles', async () => {
  await withIntegrationFixture('bundled-manager-team', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = await bundled(fixture, ['Garcon: Manager']);
    expect(await run('return add_agent("review", "x" * 49153)')).toMatchObject({
      status: 'ok', value: { error: expect.any(String) }, effects: [],
    });
    expect(await run('return message_team("review", \'"\' * 30721)')).toMatchObject({
      status: 'ok', value: { error: expect.any(String) }, effects: [],
    });
    expect(await run('return watch_agents(["review"], archive=True)')).toMatchObject({
      status: 'error', error: { code: 'RUNTIME' }, effects: [],
    });
    const reviewHold = openAi.holdNext({
      matchesLastUserText: text => text.endsWith('Synthetic review task'),
    });
    const reviewLaunch = await run('return add_agent("review", task="Synthetic review task", role="review", description="Own review")');
    expect(reviewLaunch).toMatchObject({ status: 'ok' });
    const review = reviewLaunch.value as Turn;
    const reviewPrompt = await withTimeout(reviewHold.received, 15_000, () => 'Missing review launch');
    expect(reviewPrompt.lastUserText).toContain('# Review');
    expect(reviewPrompt.lastUserText).toContain('Responsibility: Own review');
    const findHold = openAi.holdNext({
      matchesLastUserText: text => text.endsWith('Synthetic find task'),
    });
    const findLaunch = await run('return add_agent("finder", task="Synthetic find task", role="find")');
    expect(findLaunch).toMatchObject({ status: 'ok' });
    const finder = findLaunch.value as Turn;
    const findPrompt = await withTimeout(findHold.received, 15_000, () => 'Missing finder launch');
    expect(findPrompt.lastUserText).toContain('# Find');
    const init = await run('return garcon_manager_init()');
    expect(init.value).toMatchObject({
      members: {
        review: { chat_id: review.chat_id, role: 'review', description: 'Own review' },
        finder: { chat_id: finder.chat_id, role: 'find', description: '' },
      },
    });
    const watch = await run('return watch_agents(["review", "finder"])');
    expect(watch).toMatchObject({ status: 'ok', value: { watch_id: expect.any(String) } });
    const aggregate = openAi.holdNext({
      matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes('"turns"'),
    });
    reviewHold.releaseText('Synthetic review complete.');
    findHold.releaseText('Synthetic find complete.');
    await client.waitForTurnTerminal(review.chat_id, review.turn_id);
    await client.waitForTurnTerminal(finder.chat_id, finder.turn_id);
    const aggregateRequest = await withTimeout(aggregate.received, 15_000, () => 'Missing manager aggregate');
    const watchResult = resultFromModelInput(aggregateRequest.lastUserText);
    const watchValue = watchResult.value as {
      turns: (Turn & { status: string; text?: string })[];
    };
    expect(watchResult).toMatchObject({ status: 'ok' });
    expect(watchValue.turns).toHaveLength(2);
    for (const turn of [review, finder]) {
      const resultTurn = watchValue.turns.find(item => item.chat_id === turn.chat_id);
      expect(resultTurn).toMatchObject({ chat_id: turn.chat_id, turn_id: turn.turn_id, status: 'completed' });
    }
    const watchCursor = client.markEvents();
    aggregate.releaseText('Manager watch acknowledged.');
    await client.waitForTurnTerminal(parent, undefined, { afterIndex: watchCursor });
    expect(await run('return garcon_manager_init()')).toMatchObject({
      status: 'ok',
      value: {
        members: {
          review: { chat_id: review.chat_id, role: 'review', description: 'Own review' },
          finder: { chat_id: finder.chat_id, role: 'find', description: '' },
        },
      },
    });
    const followHold = openAi.holdNext({
      matchesLastUserText: text => text.endsWith('Synthetic follow-up'),
    });
    const resume = await run('return message_team("review", "Synthetic follow-up")');
    expect(resume).toMatchObject({ status: 'ok', value: { chat_id: review.chat_id, delivery: 'started' } });
    const followTurn = resume.value as Turn;
    await withTimeout(followHold.received, 15_000, () => 'Missing follow-up');
    const longReply = 'Synthetic multi-page reply. '.repeat(600).trimEnd();
    followHold.releaseText(longReply);
    await client.waitForTurnTerminal(review.chat_id, followTurn.turn_id);
    const fullTurn = await run('return read_agent_turn("review")');
    const fullValue = fullTurn.value as { text: string; next_offset?: number };
    expect(fullValue.text).toBe(longReply);
    expect(fullValue.next_offset).toBeUndefined();
    const firstPage = (await run('return read_agent_turn("review", max_pages=1)')).value as {
      text: string; next_offset: number;
    };
    expect(firstPage.text).toBe(longReply.slice(0, 4096));
    expect(firstPage.next_offset).toBe(4096);
    const remaining = (await run(`return read_agent_turn("review", offset=${firstPage.next_offset})`)).value as {
      text: string; next_offset?: number;
    };
    expect(firstPage.text + remaining.text).toBe(longReply);
    expect(remaining.next_offset).toBeUndefined();
    expect(await run('return remove_agent("review")')).toMatchObject({
      status: 'ok', value: { chat_id: review.chat_id },
    });
    expect(await run('return remove_agent("finder")')).toMatchObject({
      status: 'ok', value: { chat_id: finder.chat_id },
    });
    expect((await run('return garcon_manager_init()')).value).toEqual({ members: {} });
  }, { prepareControllerWorkspace });
}, 120_000);

test('Bundled Amp supports multi-target lists, full batches and rejects sixteen specialists', async () => {
  await withIntegrationFixture('bundled-amp-batches', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { parent, run } = await bundled(fixture, ['Garcon: Amp']);
    const multiHolds = [0, 1].map(() => openAi.holdNext({
      matchesLastUserText: text => text.startsWith('# Assignment\n\nSynthetic multi-target consultation\n\n---\n\n')
        && text.includes('# Oracle'),
    }));
    const multi = await run('return consult("multi", "Synthetic multi-target consultation", roles=["oracle"], targets={"oracle": [{}, {}]})');
    expect(multi).toMatchObject({ status: 'ok' });
    const multiData = multi.value as { roles: string[]; turns: Turn[]; watch_id: string };
    expect(multiData.roles).toEqual(['oracle', 'oracle']);
    expect(multiData.turns).toHaveLength(2);
    expect(new Set(multiData.turns.map(turn => turn.chat_id)).size).toBe(2);
    const multiRequests = await withTimeout(
      Promise.all(multiHolds.map(hold => hold.received)), 15_000, () => 'Missing multi-target launch',
    );
    expect(multiRequests).toHaveLength(2);
    const multiAggregate = openAi.holdNext({
      matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes('"turns"'),
    });
    for (const hold of multiHolds) hold.releaseText('Synthetic multi-target answer');
    for (const turn of multiData.turns) await client.waitForTurnTerminal(turn.chat_id, turn.turn_id);
    const multiAggregateRequest = await withTimeout(multiAggregate.received, 15_000, () => 'Missing multi-target aggregate');
    expect(resultFromModelInput(multiAggregateRequest.lastUserText)).toMatchObject({
      status: 'ok',
      value: {
        watch_id: multiData.watch_id,
        turns: multiData.turns.map(turn => ({
          ...turn, status: 'completed', text: 'Synthetic multi-target answer',
        })),
      },
    });
    const multiCursor = client.markEvents();
    multiAggregate.releaseText('Multi-target acknowledged.');
    await client.waitForTurnTerminal(parent, undefined, { afterIndex: multiCursor });
    const before = (await client.listChats()).sessions.length;
    expect(await run('return consult("sixteen", "Synthetic sixteen task", roles=["oracle"], targets={"oracle": [{} for i in range(16)]})')).toMatchObject({
      status: 'ok', value: { error: 'Consult at most 15 specialists per batch' }, effects: [],
    });
    expect((await client.listChats()).sessions).toHaveLength(before);
    expect(openAi.requests().filter(request => request.lastUserText.includes('Synthetic sixteen task'))).toEqual([]);
    const batchHolds = Array.from({ length: 15 }, () => openAi.holdNext({
      matchesLastUserText: text => text.startsWith('# Assignment\n\nSynthetic fifteen task\n\n---\n\n')
        && text.includes('# Oracle'),
    }));
    const batch = await run('return consult("fifteen", "Synthetic fifteen task", roles=["oracle"], targets={"oracle": [{} for i in range(15)]})');
    expect(batch).toMatchObject({ status: 'ok' });
    const batchData = batch.value as { roles: string[]; turns: Turn[]; watch_id: string };
    expect(batchData.roles).toHaveLength(15);
    expect(batchData.turns).toHaveLength(15);
    expect(new Set(batchData.turns.map(turn => turn.chat_id)).size).toBe(15);
    const batchRequests = await withTimeout(
      Promise.all(batchHolds.map(hold => hold.received)), 20_000, () => 'Missing full batch launch',
    );
    expect(batchRequests).toHaveLength(15);
    const batchAggregate = openAi.holdNext({
      matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes(batchData.watch_id),
    });
    for (const hold of batchHolds) hold.releaseText('Synthetic specialist complete');
    for (const turn of batchData.turns) await client.waitForTurnTerminal(turn.chat_id, turn.turn_id);
    const batchAggregateRequest = await withTimeout(batchAggregate.received, 20_000, () => 'Missing full batch aggregate');
    const batchResult = resultFromModelInput(batchAggregateRequest.lastUserText);
    const batchValue = batchResult.value as {
      watch_id: string; ref: string; turns: (Turn & { status: string; text?: string })[];
    };
    expect(batchResult).toMatchObject({ status: 'ok' });
    expect(batchValue.watch_id).toBe(batchData.watch_id);
    expect(batchValue.ref).toBe('fifteen');
    expect(batchValue.turns).toHaveLength(15);
    for (const turn of batchData.turns) {
      const resultTurn = batchValue.turns.find(item => item.chat_id === turn.chat_id);
      expect(resultTurn).toMatchObject({
        chat_id: turn.chat_id, turn_id: turn.turn_id, status: 'completed',
        text: 'Synthetic specialist complete',
      });
    }
    const batchCursor = client.markEvents();
    batchAggregate.releaseText('Full batch acknowledged.');
    await client.waitForTurnTerminal(parent, undefined, { afterIndex: batchCursor });
  }, { prepareControllerWorkspace });
}, 120_000);

test('Bundled Captain discovers, searches, verifies, inspects, reads turns and exports chats', async () => {
  await withIntegrationFixture('bundled-captain', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
    await allowWorkspaceReads(fixture);
    const source = fixture.newChatId();
    const seedHold = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Synthetic captainmarker source') });
    const seeded = await client.startDirectChat({
      chatId: source,
      content: 'Synthetic captainmarker source',
      projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.openAi,
    });
    await withTimeout(seedHold.received, 15_000, () => 'Missing source request');
    seedHold.releaseText('Synthetic captain reply');
    await client.waitForTurnTerminal(source, seeded.turnId);
    await client.waitForChatSearch(
      { query: 'captainmarker', sort: 'relevance' },
      ({ results }) => results.some(hit => hit.chatId === source),
    );
    const { run } = await bundled(fixture, ['Garcon: Captain']);
    expect(await run('return find_chats(filter=[1])')).toMatchObject({
      status: 'ok', value: { error: expect.any(String) }, effects: [],
    });
    const listing = await run(`return find_chats(filter="id:${source}", limit=5)`);
    expect(listing).toMatchObject({
      status: 'ok',
      effects: [],
      value: {
        items: [{ chat_id: source, agent_id: 'direct-openai-compatible' }],
        page: { offset: 0, limit: 5, total: 1, has_more: false },
        pages_read: 1,
        deduped: 0,
        truncated: false,
      },
    });
    const search = await run('return search_chats("captainmarker", verify=1, before=1, after=1)');
    expect(search).toMatchObject({ status: 'ok', effects: [] });
    const searchValue = search.value as {
      results: { chat_id: string; transcript_view_id: string; snippets: { ordinal: number }[] }[];
      verified: { chat_id: string; transcript_view_id: string; ordinal: number; window: { chat_id: string; transcript_view_id: string; messages: unknown[]; truncated: boolean } }[];
      coverage_warnings: string[];
    };
    expect(Array.isArray(searchValue.coverage_warnings)).toBeTrue();
    const hit = searchValue.results.find(result => result.chat_id === source);
    expect(hit).toBeDefined();
    expect(hit!.snippets.length).toBeGreaterThan(0);
    expect(searchValue.verified).toHaveLength(1);
    expect(searchValue.verified[0]).toMatchObject({
      chat_id: hit!.chat_id,
      transcript_view_id: hit!.transcript_view_id,
      ordinal: hit!.snippets[0]!.ordinal,
      window: { chat_id: source, transcript_view_id: hit!.transcript_view_id, truncated: false },
    });
    expect(searchValue.verified[0]!.window.messages.length).toBeGreaterThan(0);

    expect(await run(`return inspect_chat("${source}", limit=5, include=["tools"])`)).toMatchObject({
      status: 'ok',
      effects: [],
      value: {
        status: { chat_id: source, phase: 'idle', queue_count: 0, queue_paused: false },
        window: { chat_id: source, truncated: false, messages: expect.any(Array) },
      },
    });
    const childHold = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Synthetic captain child task') });
    const childLaunch = await run('return start_chat("Synthetic captain child task", ref="captain-child")');
    expect(childLaunch).toMatchObject({ status: 'ok', effects: [{ kind: 'start_chat', status: 'accepted' }] });
    const child = childLaunch.value as Turn;
    await withTimeout(childHold.received, 15_000, () => 'Missing captain child request');
    const longChildReply = 'Synthetic captain child reply. '.repeat(200).trimEnd();
    childHold.releaseText(longChildReply);
    await client.waitForTurnTerminal(child.chat_id, child.turn_id);
    const firstTurnPage = await run(`return read_turn("${child.chat_id}", "${child.turn_id}", max_pages=1)`);
    expect(firstTurnPage).toMatchObject({
      status: 'ok',
      effects: [],
      value: { chat_id: child.chat_id, turn_id: child.turn_id, status: 'completed', best_effort: false },
    });
    const firstTurnPageValue = firstTurnPage.value as { text: string; next_offset: number };
    expect(firstTurnPageValue.next_offset).toBeGreaterThan(0);
    const restTurn = await run(`return read_turn("${child.chat_id}", "${child.turn_id}", offset=${firstTurnPageValue.next_offset})`);
    expect(restTurn).toMatchObject({
      status: 'ok',
      effects: [],
      value: { chat_id: child.chat_id, turn_id: child.turn_id, status: 'completed', best_effort: false },
    });
    const restTurnValue = restTurn.value as { text: string; next_offset?: number };
    expect(firstTurnPageValue.text + restTurnValue.text).toBe(longChildReply);
    expect(restTurnValue.next_offset).toBeUndefined();
    const pagedListing = await run('return find_chats(limit=1, max_pages=3)');
    expect(pagedListing).toMatchObject({ status: 'ok', effects: [] });
    const pagedListingValue = pagedListing.value as { items: unknown[]; pages_read: number; truncated: boolean };
    expect(pagedListingValue.pages_read).toBeGreaterThan(1);
    expect(pagedListingValue.pages_read).toBeLessThanOrEqual(3);
    expect(pagedListingValue.items.length).toBeGreaterThan(1);
    const exported = await run(`return export_transcript("${source}", output_format="markdown")`);
    expect(exported).toMatchObject({ status: 'ok', effects: [] });
    const document = exported.value as { chat_id: string; document: string; total_bytes: number; next_cursor?: string };
    expect(document.chat_id).toBe(source);
    expect(document.document).toContain('Synthetic captainmarker');
    expect(document.document).toContain('Synthetic captain reply');
    expect(Buffer.byteLength(document.document)).toBe(document.total_bytes);
    expect(document.next_cursor).toBeUndefined();

    expect(await run(`return rename_chat("Synthetic captain renamed", chat_id="${source}")`)).toMatchObject({
      status: 'ok', value: { chat_id: source, success: true },
    });
    expect(await run(`return set_chat_tags(["captain", "synthetic"], chat_id="${source}")`)).toMatchObject({
      status: 'ok', value: { chat_id: source, success: true },
    });
    const renamed = await run(`return find_chats(filter="tag:captain id:${source}", limit=5)`);
    expect(renamed).toMatchObject({
      status: 'ok',
      effects: [],
      value: {
        items: [{ chat_id: source, title: 'Synthetic captain renamed' }],
        page: { total: 1, has_more: false },
      },
    });
  }, { prepareControllerWorkspace: prepareCaptainWorkspace });
}, 120_000);
