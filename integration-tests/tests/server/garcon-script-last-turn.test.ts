import { expect, test } from 'bun:test';
import { withTimeout } from '../../support/deferred.js';
import { directScriptRunner, prepareScriptWorkspace } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

const prepareControllerWorkspace = prepareScriptWorkspace({ read_chats: 'allow', run_child_chats: 'allow' });

test('chat_status and list_child_chats name a turn that failed, was stopped or was cut off by a restart', async () => {
  await withIntegrationFixture('script-last-turn', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const run = directScriptRunner(fixture, fixture.newChatId(), 'last turn');
    const start = async (label: string) => {
      const held = openAi.holdNext({ matchesLastUserText: text => text.endsWith(`Synthetic ${label} child`) });
      const started = await run(`return start_child_chat("Synthetic ${label} child", ref="${label}")["chat_id"]`);
      await withTimeout(held.received, 15_000, () => `Missing ${label} child`);
      return { held, id: started.value as string };
    };
    const look = async (id: string) => (await run(`
return [chat_status("${id}").get("last_turn"), [child.get("last_turn") for child in list_child_chats()["items"] if child["chat_id"] == "${id}"][0]]`)).value;

    const failed = await start('failing');
    expect(await look(failed.id)).toEqual([null, null]);
    let cursor = client.markEvents();
    failed.held.releaseStreamError('Synthetic usage limit');
    expect((await client.waitForTurnTerminal(failed.id, undefined, { afterIndex: cursor })).type).toBe('agent-run-failed');
    expect(await look(failed.id)).toEqual(['failed', 'failed']);

    const stopped = await start('stopped');
    const aborted = stopped.held.expectAbort();
    await run(`return stop_child_chat("${stopped.id}")`);
    await aborted;
    await client.waitForProcessing(stopped.id, false);
    expect(await look(stopped.id)).toEqual(['interrupted', 'interrupted']);

    const done = openAi.holdNext({ matchesLastUserText: text => text.includes('\nSynthetic second try\n') });
    cursor = client.markEvents();
    await run(`return resume_child_chat("${failed.id}", "Synthetic second try")`);
    await withTimeout(done.received, 15_000, () => 'Missing second try');
    done.releaseText('Done');
    await client.waitForTurnTerminal(failed.id, undefined, { afterIndex: cursor });
    expect(await look(failed.id)).toEqual([null, null]);

    const lost = await start('lost');
    const closed = lost.held.expectAbort();
    await fixture.restartGarcon();
    await closed;
    const again = directScriptRunner(fixture, fixture.newChatId(), 'after restart');
    expect((await again(`return [chat_status(child).get("last_turn") for child in ["${lost.id}", "${stopped.id}"]]`)).value)
      .toEqual(['interrupted', 'interrupted']);
  }, { prepareControllerWorkspace });
}, 60_000);
