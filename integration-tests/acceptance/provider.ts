import { expect } from 'playwright/test';
import type { StartChatCommandRequest } from '../../contract/chat-command-contracts.js';
import type { ChromiumFixtureOptions } from '../support/chromium-fixture.js';
import { openChat, transcript } from './chat.js';
import { journey, reviewPause } from './journey.js';

interface ScriptedProvider extends ChromiumFixtureOptions {
  model: { assertSettled(): void };
  dispose(): void | Promise<void>;
}

export async function runScriptedProvider(
  { model, dispose, ...options }: ScriptedProvider,
  run: (options: ChromiumFixtureOptions) => Promise<void>,
) {
  let failed = false;
  try {
    await run(options);
    model.assertSettled();
  } catch (error) {
    failed = true;
    throw error;
  } finally {
    try {
      await dispose();
    } catch (error) {
      if (!failed) throw error;
      console.error(error);
    }
  }
}

export function providerJourney(
  id: string,
  request: (input: { chatId: string; projectPath: string; command: string }) => StartChatCommandRequest,
  setup: (intro: string, answer: string) => Promise<ScriptedProvider>,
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
    await runScriptedProvider(await setup(intro, answer), run);
  });
}
