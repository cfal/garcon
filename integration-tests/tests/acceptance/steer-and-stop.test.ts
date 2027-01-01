import { expect } from 'playwright/test';
import type { QueuedSteerCommandResponse, SteerCommandResponse } from '../../../contract/chat-command-contracts.js';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, transcript } from '../../acceptance/chat.js';
import { codexAssistantMessage, type HeldCodexTurn } from '../../support/fake-codex-model.js';
import { waitForInterruptedTurn } from '../../support/live-agent.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

let held: HeldCodexTurn;

journey('steer-and-stop', async (fixture, show) => {
  const { page, integration } = fixture;
  const { client } = integration;
  const chatId = integration.newChatId();
  const command = 'Review the navigation layout.';
  const guidance = 'Focus on keyboard navigation.';
  const active = await client.startChat(liveCodexStartRequest({
    chatId, projectPath: integration.executionDirs.project, command,
  }));
  await held.requested;
  const composer = await openChat(fixture, chatId);
  const stop = page.getByRole('button', { name: 'Stop', exact: true }).describe('Stop');
  await expect(stop).toBeVisible();
  await show(async () => {
    await composer.fill(guidance);
    const [response] = await Promise.all([
      page.waitForResponse('**/api/v1/chats/steer'),
      composer.press('Control+Enter'),
    ]);
    expect(response.status()).toBe(202);
    const receipt: SteerCommandResponse | QueuedSteerCommandResponse = await response.json();
    if (receipt.delivery === 'queued') throw new Error('Steering was queued');
    expect(receipt.turnId).toBe(active.turnId);
    await expect(composer).toHaveValue('');
    await transcript(fixture, chatId, [command, guidance], []);
    await reviewPause(1400);
    const afterIndex = client.markEvents();
    await stop.click();
    await waitForInterruptedTurn(client, chatId, active.turnId, afterIndex);
    await client.waitForProcessing(chatId, false, { afterIndex });
    await expect(stop).toBeHidden();
    await transcript(fixture, chatId, [command, guidance], []);
  });
}, async start => {
  const environment = await startScriptedCodexTestEnvironment();
  held = environment.model.scriptHeldTurn([codexAssistantMessage('Review complete.')]);
  let failed = false;
  try {
    await start({ serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } catch (error) {
    failed = true;
    throw error;
  } finally {
    held.release();
    await environment.dispose().catch(error => {
      if (!failed) throw error;
      console.error(error);
    });
  }
});
