import { join } from 'node:path';
import { expect } from 'playwright/test';
import { reviewPause } from '../../acceptance/clip.js';
import { journey } from '../../acceptance/journey.js';
import { runScriptedProvider } from '../../acceptance/provider.js';
import { openChat } from '../../acceptance/chat.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

journey('tool-rendering', async (fixture, show) => {
  const { page, integration } = fixture;
  const chatId = integration.newChatId();
  const projectPath = integration.executionDirs.project;
  const turn = await integration.client.startChat(liveClaudeStartRequest({
    chatId, projectPath, command: 'Help prepare the release.', permissionMode: 'bypassPermissions',
  }));
  await integration.client.waitForTurnTerminal(chatId, turn.turnId);
  const composer = await openChat(fixture, chatId);
  await show(async () => {
    await composer.fill('Create a draft status file, check it and mark it ready.');
    await composer.press('Enter');
    const answer = page.locator('[data-chat-row-id]').getByText('Release status updated.');
    await expect(answer).toBeInViewport();
    expect(await Bun.file(join(projectPath, 'status.txt')).text()).toBe('Ready\n');
    const { messages } = await integration.client.getMessages(chatId);
    expect(messages.map(row => row.message.type).filter(type => type.endsWith('-tool-use')))
      .toEqual(['bash-tool-use', 'read-tool-use', 'edit-tool-use']);
    const group = page.locator('[data-chat-tool-group-count="3"]');
    await expect(group).toBeInViewport();
    if (await group.getAttribute('aria-expanded') === 'false') await group.describe('Show tool activity').click();
    const rows = page.locator('[data-chat-row-id]');
    const command = rows.getByText('echo Draft > status.txt');
    await expect(command).toBeVisible();
    await expect(command).toBeInViewport();
    for (const label of ['Read', 'Edit']) {
      const row = rows.filter({ has: page.getByText(label, { exact: true }) });
      for (const text of [label, 'status.txt']) {
        const item = row.getByText(text, { exact: true });
        await expect(item).toBeVisible();
        await expect(item).toBeInViewport();
      }
    }
    const edit = rows.filter({ has: page.getByText('Edit', { exact: true }) });
    await edit.getByRole('button', { name: 'Expand', exact: true }).describe('Review changes').click();
    const diff = edit.locator('.typography-inline-diff');
    for (const text of ['Draft', 'Ready']) {
      const line = diff.getByText(text, { exact: true });
      await expect(line).toBeVisible();
      await expect(line).toBeInViewport();
    }
    await reviewPause(1600);
  });
}, async run => {
  const environment = await startScriptedClaudeTestEnvironment();
  const { model } = environment;
  model.scriptTurn([claudeText('Which file should I update?')]);
  model.scriptTurn([claudeToolUse('toolu_create', 'Bash', { command: 'echo Draft > status.txt' })]);
  model.scriptTurn([claudeToolUse('toolu_read', 'Read', { file_path: 'status.txt' })]);
  model.scriptTurn([claudeToolUse('toolu_edit', 'Edit', { file_path: 'status.txt', old_string: 'Draft', new_string: 'Ready' })]);
  model.scriptTurn([claudeText('Release status updated.')]);
  await runScriptedProvider(environment, run);
});
