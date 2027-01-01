import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import { clickWorkspaceWindowAddAction, collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';
import { rename } from 'node:fs/promises';
import { join } from 'node:path';
import { initializeFixtureRepository, runFixtureGit } from '../../support/git-fixture.js';

journey('git-changes', async (fixture, show) => {
  const project = fixture.integration.executionDirs.project;
  await initializeFixtureRepository(project);
  await rename(join(project, 'example.txt'), join(project, 'guide.txt'));
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await openChat(fixture, chatId);
  await collapseCanonicalFilesWindow(page);
  await clickWorkspaceWindowAddAction(page, 'Open Workbench');
  const git = page.locator('[data-workspace-surface-id="singleton:git"]');
  const commit = page.locator('[data-workspace-surface-id="singleton:commit"]');
  const status = () => runFixtureGit(project, 'status', '--porcelain');
  const staged = 'R  example.txt -> guide.txt\n';
  const row = (path: string) => commit.locator('[data-commit-tree-row="' + path + '"] input[type="checkbox"]').describe(path);
  await show(async () => {
    await git.getByRole('button', { name: 'Commit', exact: true }).describe('Commit changes').click();
    const stage = async () => {
      await row('example.txt').check();
      await row('guide.txt').check();
      await expect.poll(status).toBe(staged);
    };
    await stage();
    await reviewPause(1600);
    await row('guide.txt').uncheck();
    await expect.poll(status).toBe(' D example.txt\n?? guide.txt\n');
    await reviewPause(1600);
    await stage();
    const title = 'Rename the project guide';
    await commit.getByPlaceholder('Commit message...').describe('Commit message').fill(title);
    await commit.getByRole('button', { name: 'Commit', exact: true }).describe('Commit').click();
    await expect.poll(status).toBe('');
    expect(await runFixtureGit(project, 'log', '-1', '--format=%s')).toBe(title + '\n');
  });
});
