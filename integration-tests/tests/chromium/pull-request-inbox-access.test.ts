import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { chmod, copyFile, mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { GhStatusResponse } from '../../../contract/gh.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { expectServedWebBuild } from '../../support/workflow-browser.js';

test('mobile opens the project PR inbox despite a cached failed GitHub check', async () => {
  await withChromiumFixture('pull-request-inbox-access', async ({ page, integration, assertNoBrowserErrors, consumeExpectedBrowserErrors }) => {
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
    const { client, executionDirs } = integration;
    const chatId = integration.newChatId();
    const accepted = await client.startDirectChat({
      chatId, projectPath: executionDirs.project, content: 'Synthetic project chat', agent: integration.directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, accepted.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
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
    await browserExpect(inbox.locator('[data-pr-inbox-row$="#7"]')).toBeVisible();
    expect(statusChecks).toBe(1);
    await capture('inbox-access-mobile');
    await page.setViewportSize({ width: 1440, height: 900 });
    const prsTab = page.getByRole('tab', { name: 'PRs', exact: true });
    await prsTab.click();
    await browserExpect(inbox.locator('[data-pr-inbox-row$="#7"]')).toBeVisible();
    await capture('inbox-access-desktop');

    await expectServedWebBuild(integration.garcon.baseUrl);
    await page.reload();
    await browserExpect(prsTab).toHaveAttribute('aria-selected', 'false');
    await prsTab.click();
    await browserExpect(prsTab).toHaveAttribute('aria-selected', 'true');
    await browserExpect(inbox.locator('[data-pr-inbox-row$="#7"]')).toBeVisible();
    const requests: string[] = [];
    page.on('request', request => requests.push(request.method() + ' ' + new URL(request.url()).pathname));
    const row = inbox.locator('[data-pr-inbox-row$="#7"]');
    await browserExpect(row).toContainText('Synthetic browser pull');
    const refresh = inbox.getByRole('button', { name: 'Refresh pull requests', exact: true });
    await page.route('**/api/v1/gh/pull-requests?**', route => route.fulfill({
      status: 503, json: { error: 'Synthetic list failure', errorCode: 'GH_OPERATION_FAILED' },
    }), { times: 1 });
    await refresh.click();
    await browserExpect(inbox.getByRole('alert')).toContainText('Synthetic list failure');
    await browserExpect(row).toContainText('Synthetic browser pull');
    consumeExpectedBrowserErrors(['console.error: Failed to load resource: the server responded with a status of 503 (Service Unavailable)']);
    await writeFile(join(executionDirs.project, 'gh-fixture.json'), JSON.stringify({
      ...githubFixture, pulls: [{ number: 7, title: 'Updated browser pull' }],
    }));
    const refreshed = page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/gh/pull-requests');
    await inbox.getByRole('button', { name: 'Retry', exact: true }).click();
    const response = await refreshed;
    expect(response.status()).toBe(200);
    expect(response.request().method()).toBe('GET');
    expect(Object.fromEntries(new URL(response.url()).searchParams)).toMatchObject({
      executorId: 'local', project: executionDirs.project,
    });
    await browserExpect(row).toContainText('Updated browser pull');
    await row.click();
    await inbox.locator('[data-pr-tab="checks"]').click();
    await browserExpect(inbox.getByText('Synthetic build', { exact: true })).toBeVisible();
    await inbox.locator('[data-pr-tab="changes"]').click();
    await browserExpect(inbox.getByText('+changed', { exact: true })).toBeVisible();
    await browserExpect(inbox.locator('[data-pr-detail] textarea')).toHaveCount(0);
    expect(requests.filter(path => path.includes('/api/v1/workflows') || (path.includes('/api/v1/gh/') && !path.startsWith('GET ')))).toEqual([]);
    expect((await client.listChats()).sessions).toHaveLength(1);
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
  statusChecks: [{ __typename: 'CheckRun', name: 'Synthetic build', status: 'COMPLETED', conclusion: 'SUCCESS' }],
};
