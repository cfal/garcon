import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { chmod, copyFile, mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { GhStatusResponse } from '../../../contract/gh.js';
import type { ConnectPullRequestRepository } from '../../../contract/pull-request-browser.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { expectServedWebBuild } from '../../support/workflow-browser.js';

test('mobile opens the global PR inbox despite a cached failed GitHub check', async () => {
  await withChromiumFixture('pull-request-inbox-access', async ({ page, integration, assertNoBrowserErrors }) => {
    let statusChecks = 0;
    await page.route('**/api/v1/gh/status?*', route => {
      statusChecks++;
      const status: GhStatusResponse = { available: false, authenticated: false, reason: 'gh_missing' };
      return route.fulfill({ json: { ...status, executorId: 'local', instanceId: 'synthetic-instance' } });
    });
    const capture = async (name: string) => {
      const directory = process.env.GARCON_SCREENSHOT_DIR;
      if (!directory) return;
      await mkdir(directory, { recursive: true });
      await page.screenshot({ path: join(directory, `${name}.png`) });
    };
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'GitHub', exact: true }).click();
    await browserExpect(settings.getByText('Not installed', { exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await browserExpect(settings).toBeHidden();

    await page.setViewportSize({ width: 390, height: 844 });
    await page.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
    await browserExpect(page.getByRole('menuitem', { name: 'Open PRs', exact: true })).toBeVisible();
    await capture('inbox-access-menu-mobile');
    await page.getByRole('menuitem', { name: 'Open PRs', exact: true }).click();
    const inbox = page.locator('[data-workspace-surface-id="singleton:pull-requests"][aria-hidden="false"]');
    await browserExpect(inbox.locator('[data-pr-inbox-connect]')).toBeVisible();
    expect(statusChecks).toBe(1);
    await capture('inbox-access-mobile');
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.getByRole('tab', { name: 'PRs', exact: true }).click();
    await browserExpect(inbox.locator('[data-pr-inbox-connect]')).toBeVisible();
    await capture('inbox-access-desktop');

    const { client, executionDirs } = integration;
    await expectServedWebBuild(integration.garcon.baseUrl);
    await page.reload();
    await browserExpect(inbox.locator('[data-pr-inbox-connect]')).toBeVisible();
    const requests: string[] = [];
    page.on('request', request => requests.push(new URL(request.url()).pathname));
    await inbox.locator('[data-pr-inbox-connect]').click();
    const dialog = page.locator('[data-pr-connections]');
    await dialog.getByRole('combobox', { name: 'Executor', exact: true }).selectOption('local');
    await dialog.getByRole('textbox', { name: 'Absolute checkout path', exact: true }).fill(executionDirs.project);
    const connecting = page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/pull-requests/connections');
    await dialog.getByRole('button', { name: 'Connect repository', exact: true }).click();
    const connected = await connecting;
    expect(connected.status()).toBe(200);
    expect(connected.request().postDataJSON()).toEqual({
      executorId: 'local', projectPath: executionDirs.project,
    } satisfies ConnectPullRequestRepository);
    await browserExpect(dialog.locator('[data-pr-connection]')).toContainText('@synthetic-viewer');
    await browserExpect(dialog.getByRole('link', { name: 'git.example.invalid/demo/browser' })).toBeVisible();
    await browserExpect(dialog.getByRole('button', { name: 'Disconnect', exact: true })).toHaveCount(0);
    await dialog.getByRole('button', { name: 'Close', exact: true }).click();
    const row = inbox.locator('[data-pr-inbox-row]');
    await browserExpect(row).toContainText('Synthetic browser pull');

    await writeFile(join(executionDirs.project, 'gh-fixture.json'), JSON.stringify({
      ...githubFixture, fail: { 'api graphql': 'Synthetic scan failure' },
    }));
    await inbox.locator('[data-pr-repositories-button]').click();
    const scan = page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/pull-requests/scan');
    await dialog.getByRole('button', { name: 'Scan now', exact: true }).click();
    expect((await scan).status()).toBe(202);
    await browserExpect(dialog.locator('[data-pr-connection] [role="status"]')).toContainText('Synthetic scan failure');
    await dialog.getByRole('button', { name: 'Close', exact: true }).click();
    await browserExpect(row).toContainText('Synthetic browser pull');
    expect(requests.filter(path => path.startsWith('/api/v1/workflows') || path.startsWith('/api/v1/pull-request-reviews'))).toEqual([]);
    expect((await client.listChats()).sessions).toEqual([]);
    expect(await Bun.file(join(executionDirs.project, 'gh-comments.json')).exists()).toBe(false);
    assertNoBrowserErrors();
  }, undefined, {
    executionBackend: 'local',
    resolveServerEnvironment: dirs => ({ PATH: `${join(dirs.root, 'gh-bin')}:${process.env.PATH}` }),
    prepareWorkspace: async dirs => {
      const bin = join(dirs.root, 'gh-bin');
      await mkdir(bin);
      await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
      await chmod(join(bin, 'gh'), 0o755);
      await symlink(process.execPath, join(bin, 'bun'));
      await initializeFixtureRepository(dirs.project);
      await writeFile(join(dirs.project, 'gh-fixture.json'), JSON.stringify(githubFixture));
    },
  });
}, 120_000);

const githubFixture = {
  label: 'synthetic-viewer',
  host: 'git.example.invalid',
  owner: 'demo',
  repository: 'browser',
  pulls: [{ number: 7, title: 'Synthetic browser pull' }],
};
