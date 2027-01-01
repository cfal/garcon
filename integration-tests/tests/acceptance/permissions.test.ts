import { join } from 'node:path';
import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { runScriptedProvider } from '../../acceptance/provider.js';
import { openChat } from '../../acceptance/chat.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

journey('permissions', async (fixture, show) => {
  const { page, integration } = fixture;
  const chatId = integration.newChatId();
  const projectPath = integration.executionDirs.project;
  const turn = await integration.client.startChat(liveClaudeStartRequest({
    chatId, projectPath, command: 'Prepare the draft and ask before publishing.',
  }));
  await integration.client.waitForTransientPermission(chatId, () => true);
  await openChat(fixture, chatId);
  await show(async () => {
    await page.getByRole('button', { name: 'Allow once', exact: true }).describe('Allow draft').click();
    await page.getByRole('button', { name: 'Deny', exact: true }).describe('Deny publishing').click();
    await page.getByRole('radio', { name: /Review/ }).describe('Review').check();
    await page.getByRole('button', { name: 'Submit answer', exact: true }).describe('Submit answer').click();
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    expect(await Bun.file(join(projectPath, 'draft.txt')).exists()).toBe(true);
    expect(await Bun.file(join(projectPath, 'published.txt')).exists()).toBe(false);
    await expect(page.getByText('Draft ready for review.', { exact: true }).last()).toBeInViewport();
  });
}, async run => {
  const environment = await startScriptedClaudeTestEnvironment();
  const { model } = environment;
  model.scriptTurn([claudeToolUse('toolu_draft', 'Bash', { command: 'touch draft.txt' })]);
  model.scriptTurn([claudeToolUse('toolu_publish', 'Bash', { command: 'touch published.txt' })]);
  model.scriptTurn([claudeToolUse('toolu_question', 'AskUserQuestion', { questions: [{
    question: 'What should we do next?', header: 'Next step', multiSelect: false,
    options: [{ label: 'Review', description: 'Read the draft' }, { label: 'Wait', description: 'Pause here' }],
  }] })]);
  model.scriptTurn(request => {
    expect(request.toolResults.find(item => item.toolUseId === 'toolu_question')?.content).toContain('Review');
    return [claudeText('Draft ready for review.')];
  });
  await runScriptedProvider(environment, run);
});
