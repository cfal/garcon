import { expect } from 'playwright/test';
import type { StartChatCommandRequest } from '../../contract/chat-command-contracts.js';
import type { ChromiumFixtureOptions } from '../support/chromium-fixture.js';
import { openChat, transcript } from './chat.js';
import { reviewPause } from './clip.js';
import { journey } from './journey.js';

interface ScriptedProvider<Reply> extends ChromiumFixtureOptions {
  model: {
    scriptTurn(replies: Reply[]): void;
    assertSettled(): void;
    requests(): readonly { lastUserText: string; userTexts: readonly string[]; body: Record<string, unknown> }[];
  };
  dispose(): void | Promise<void>;
}

export async function runScriptedProvider<Reply>(
  { model, dispose, ...options }: ScriptedProvider<Reply>,
  run: (options: ChromiumFixtureOptions) => Promise<void>,
) {
  try {
    await run(options);
    model.assertSettled();
  } catch (error) {
    await (async () => dispose())().catch(console.error);
    throw error;
  }
  await dispose();
}

export function providerJourney<Reply>(
  id: string,
  request: (input: { chatId: string; projectPath: string; command: string }) => StartChatCommandRequest,
  start: () => ScriptedProvider<Reply> | Promise<ScriptedProvider<Reply>>,
  reply: (text: string) => Reply,
) {
  const command = 'Help me prepare a launch checklist.';
  const intro = 'Start with a test of the release build.';
  const question = 'What comes next?';
  const answer = 'Publish the release notes and invite feedback.';
  journey('provider-' + id, async (fixture, show) => {
    const { integration } = fixture;
    const chatId = integration.newChatId();
    const { client } = integration;
    const turn = await client.startChat(request({ chatId, projectPath: integration.executionDirs.project, command }));
    await client.waitForTurnTerminal(chatId, turn.turnId);
    expect((await client.getChatSnapshot(chatId)).chat.agentId).toBe(id);
    const composer = await openChat(fixture, chatId);
    await transcript(fixture, chatId, [command], [intro]);
    await show(async () => {
      await reviewPause(1800);
      const afterIndex = client.markEvents();
      await composer.fill(question);
      await fixture.page.getByRole('button', { name: 'Send message', exact: true }).describe('Send').click();
      await client.waitForTurnTerminal(chatId, undefined, { afterIndex });
      await transcript(fixture, chatId, [command, question], [intro, answer]);
    });
  }, async run => {
    const environment = await start();
    for (const text of [intro, answer]) environment.model.scriptTurn([reply(text)]);
    await runScriptedProvider(environment, async options => {
      await run(options);
      const requests = environment.model.requests();
      expect(requests).toHaveLength(2);
      expect(requests[0].lastUserText).toContain(command);
      const followUp = requests[1];
      expect(followUp.lastUserText).toContain(question);
      expect(followUp.userTexts.slice(0, -1).join('\n')).toContain(command);
      expect(JSON.stringify(followUp.body.messages ?? followUp.body.input)).toContain(intro);
    });
  });
}
