import { expect } from 'playwright/test';
import { claudeText } from '../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../support/live-claude.js';
import { waitForPersistedNativeSession } from '../support/persisted-chat.js';
import { startScriptedClaudeTestEnvironment } from '../support/scripted-claude.js';
import type { ChromiumFixture } from '../support/chromium-fixture.js';
import { openChat, transcript } from './chat.js';
import { runScriptedProvider } from './provider.js';

export const prompt = 'Where does the trail start?';
export const answer = 'Start at the north gate.';

export async function nativeHistory(run: Parameters<typeof runScriptedProvider>[1], replies: string[] = []) {
  const environment = await startScriptedClaudeTestEnvironment();
  for (const reply of [answer, ...replies]) environment.model.scriptTurn([claudeText(reply)]);
  await runScriptedProvider(environment, async options => {
    await run(options);
    const requests = environment.model.requests();
    expect(requests).toHaveLength(1 + replies.length);
    for (const { body } of requests.slice(1)) {
      const history = JSON.stringify(body.messages);
      expect(history).toContain(prompt);
      expect(history).toContain(answer);
    }
  });
}

export async function openNativeChat(fixture: ChromiumFixture) {
  const { integration } = fixture;
  const { client } = integration;
  const chatId = integration.newChatId();
  const turn = await client.startChat(liveClaudeStartRequest({
    chatId, projectPath: integration.executionDirs.project, command: prompt,
  }));
  await client.waitForTurnTerminal(chatId, turn.turnId);
  const binding = await waitForPersistedNativeSession({ directories: integration.dirs, chatId, agentId: 'claude' });
  const path = binding.nativeSession?.value.path;
  if (typeof path !== 'string') throw new Error('Missing native history');
  await expect.poll(() => Bun.file(path).text()).toContain(answer);
  const composer = await openChat(fixture, chatId);
  await transcript(fixture, chatId, [prompt], [answer]);
  return { chatId, composer, path, original: await client.getMessages(chatId) };
}
