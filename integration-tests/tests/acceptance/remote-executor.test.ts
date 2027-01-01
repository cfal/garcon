import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import { join } from 'node:path';
import { readFile, writeFile } from 'node:fs/promises';

journey('remote-executor', async (fixture, show) => {
  const project = fixture.integration.executionDirs.project;
  const path = join(project, 'notes.txt');
  await writeFile(path, 'Draft notes');
  const local = join(fixture.integration.dirs.project, 'notes.txt');
  await writeFile(local, 'Local copy');
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await openChat(fixture, chatId);
  const entry = (name: string) => page.locator('[data-file-tree-entry-text]').filter({ hasText: name }).describe(name);
  const surface = page.locator('[data-workspace-surface-id^="file:"][aria-hidden="false"]');
  const source = surface.locator('.cm-content').describe('Notes');
  await show(async () => {
    await entry('notes.txt').click();
    await expect(source).toHaveText('Draft notes');
    const endpoint = '/api/v1/executors/' + client.executorId;
    await client.patch(endpoint, { enabled: false });
    await expect(surface.getByRole('status').filter({ hasText: 'Files unavailable' })).toBeVisible();
    await source.press('ControlOrMeta+a');
    await page.keyboard.insertText('Release notes ready for review');
    const save = surface.getByRole('button', { name: 'Save', exact: true });
    await expect(save).toBeDisabled();
    await reviewPause(1600);
    expect(await readFile(path, 'utf8')).toBe('Draft notes');
    await client.patch(endpoint, { enabled: true });
    await expect(save).toBeEnabled();
    await source.press('ControlOrMeta+s');
    await expect.poll(() => readFile(path, 'utf8')).toBe('Release notes ready for review');
    expect(await readFile(local, 'utf8')).toBe('Local copy');
  });
}, run => run({ projectRoots: 'separate' }));
