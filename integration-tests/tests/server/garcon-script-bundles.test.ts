import { expect, test } from 'bun:test';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withTimeout } from '../../support/deferred.js';
import { completeScript, prepareScriptWorkspace, resultFromModelInput } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

type Turn = { chat_id: string; turn_id: string };
const prepareControllerWorkspace = prepareScriptWorkspace({ retire_child: 'allow', send_message: 'deny' });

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
  async function run(source: string) {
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
        expect(lastUserText).toContain('discover_agents()');
      }
      if (titles.includes('Garcon: Amp')) {
        expect(lastUserText).toContain('consult(batch, task, *, roles=');
        expect(lastUserText).toContain('review_diff(batch, task, *, archive=');
        expect(lastUserText).toContain('read_answer(child_id, accepted_turn, *, offset=');
      }
      expect(lastUserText).not.toContain('message_manager(body)');
    }
    return completeScript(fixture, parent, turn.turnId, request, source);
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
    const member = (roster.value as { members: { review: { chat_id: string; turn_id: string } } }).members.review;
    const child = member.chat_id;
    expect(member.turn_id).toBeTruthy();
    expect(await run('return describe_agent("review", "Checking rollout")')).toMatchObject({
      status: 'ok', value: { label: 'review', member: { chat_id: child, description: 'Checking rollout' } },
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
    const hold = (heading: string, suffix: string) => openAi.holdNext({
      matchesLastUserText: text => text.includes(heading) && text.endsWith(suffix),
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
    const answer = '界'.repeat(1800);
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
    const first = (await run(`return read_answer(${args})`)).value as { text: string; next_offset: number };
    expect(first.next_offset).toBe(4095);
    const last = (await run(`return read_answer(${args}, offset=${first.next_offset})`)).value as { text: string; next_offset?: number };
    expect(first.text + last.text).toBe(answer);
    expect(last.next_offset).toBeUndefined();

    const reviewHold = hold('# Completed-diff review protocol', 'Review staged diff');
    const reviewLaunch = await run('return review_diff("rev1", "Review staged diff")');
    expect(reviewLaunch).toMatchObject({ status: 'ok', value: { roles: ['oracle'] } });
    const reviewData = reviewLaunch.value as { turns: Turn[]; watch_id: string };
    const reviewPrompt = await withTimeout(reviewHold.received, 15_000, () => 'Missing diff review');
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
