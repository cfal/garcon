import { expect } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import { join } from 'node:path';
import { readFile, writeFile } from 'node:fs/promises';

journey('files-edit', async (fixture, show) => {
  const project = fixture.integration.executionDirs.project;
  const path = join(project, 'notes.txt');
  await writeFile(path, 'Draft notes');
  const invalid = join(project, 'archive.txt');
  const bytes = Buffer.from([0xff, 0x41, 0xfe]);
  await writeFile(invalid, bytes);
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
    await source.press('ControlOrMeta+a');
    await page.keyboard.insertText('Release notes ready for review');
    await source.press('ControlOrMeta+s');
    await expect.poll(() => readFile(path, 'utf8')).toBe('Release notes ready for review');
    await page.getByRole('tab', { name: 'Files', exact: true }).describe('Files').click();
    await fixture.withExpectedConsoleErrors(['Failed to load resource: the server responded with a status of 400 (Bad Request)'], async () => {
      await entry('archive.txt').click();
      await expect(surface.getByText(/not valid UTF-8/).first()).toBeVisible();
    });
    await expect(surface.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
    await page.keyboard.press('ControlOrMeta+s');
    expect(await readFile(invalid)).toEqual(bytes);
  });
});
