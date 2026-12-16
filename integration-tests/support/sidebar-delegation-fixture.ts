import { enableAgentScripts, script, scriptResult } from './agent-scripts.js';
import type { IntegrationFixture } from './integration-fixture.js';

export async function createSidebarDelegationFixture(fixture: IntegrationFixture) {
  await enableAgentScripts(fixture, { start_chat: 'allow' });
  const roots = [fixture.newChatId(), fixture.newChatId()];
  const children: string[][] = [];
  for (const [index, root] of roots.entries()) {
    const prompt = `Synthetic branch ${index}`;
    const refs = index === 0 ? ['first', 'second'] : ['third'];
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const cursor = fixture.client.markEvents();
    const started = await fixture.client.startDirectChat({
      chatId: root, content: prompt, projectPath: fixture.dirs.project, agent: fixture.directAgents.openAi,
    });
    await held.received;
    held.releaseText(script(`return [${refs.map(ref => `start_chat("Synthetic ${ref} task.", ref="${ref}", title="Synthetic ${ref} child")`).join(', ')}]`));
    const receipt = await fixture.fakeProviders.openAi.waitForRequest({
      matchesLastUserText: text => text.startsWith('<garcon-script-result>')
        && scriptResult(text).effects[0]?.ref === refs[0],
    });
    const result = scriptResult(receipt.lastUserText);
    if (result.status !== 'ok' || result.effects.length !== refs.length) throw new Error('Missing sidebar delegations');
    const ids: string[] = [];
    for (const [index, detail] of result.effects.entries()) {
      if (detail.kind !== 'start_chat' || detail.status !== 'accepted' || detail.ref !== refs[index]
        || typeof detail.chatId !== 'string') throw new Error('Missing synthetic child');
      ids.push(detail.chatId);
      await fixture.client.waitForTurnTerminal(detail.chatId, undefined, { afterIndex: cursor });
    }
    await fixture.client.waitForTurnTerminal(root, started.turnId, { afterIndex: cursor });
    children.push(ids);
  }
  const [a, b] = roots;
  const [a1, a2] = children[0]!;
  const [b1] = children[1]!;
  if (!a || !b || !a1 || !a2 || !b1) throw new Error('Incomplete synthetic sidebar forest');
  const canonical = [a1, b, a, b1, a2];
  for (const chatId of [...canonical].reverse()) {
    await fixture.client.reorderChat({ chatId, placement: { kind: 'boundary', boundary: 'top' } });
  }
  return { a, b, a1, a2, b1, canonical };
}
