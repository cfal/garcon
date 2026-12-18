import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import type {
  ExecutorScriptPolicySnapshot,
  WorkspaceScriptPolicySnapshot,
} from '../../../contract/script-permissions.js';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { directScriptRunner, workspacePolicyRequest } from '../../support/garcon-script.js';

const WORKSPACE_POLICY_PATH = '/api/v1/script-permissions/workspace';
const PROFILE_PATH = `${WORKSPACE_POLICY_PATH}/profile`;
const executorPolicyPath = (executorId: string) => `/api/v1/script-permissions/executors/${executorId}`;

async function openPermissionsSettings(page: Page): Promise<Locator> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
  await settings.getByRole('tab', { name: 'Permissions', exact: true }).click();
  return settings;
}

test('Enter in the rule search never saves a dirty profile draft', async () => {
  await withChromiumFixture('permission-search-enter', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const profileWrites: unknown[] = [];
    page.on('request', (request) => {
      if (request.method() === 'PUT' && new URL(request.url()).pathname === PROFILE_PATH) {
        profileWrites.push(request.postDataJSON());
      }
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    const settings = await openPermissionsSettings(page);
    const permissions = settings.getByRole('tabpanel', { name: 'Permissions', exact: true });
    const profiles = permissions.getByRole('group', { name: 'Profiles', exact: true });

    phase('editing a new profile');
    await profiles.getByRole('button', { name: 'New profile', exact: true }).click();
    await expect(permissions.getByRole('heading', { name: 'New profile', exact: true })).toBeVisible();
    const name = permissions.getByRole('textbox', { name: 'Profile name', exact: true });
    await expect(name).toHaveValue('New profile');
    await name.fill('Support');
    const search = permissions.getByRole('searchbox', { name: 'Search rules', exact: true });
    await search.fill('read chat');
    const readChat = permissions.locator('[data-rule="read_chat"]');
    await expect(readChat).toBeVisible();
    await readChat.getByRole('radio', { name: 'Allow', exact: true }).check();
    await expect(permissions.getByText('Unsaved changes', { exact: true })).toBeVisible();

    phase('pressing Enter in the rule search');
    await search.focus();
    await page.keyboard.press('Enter');
    await search.fill('list chats');
    await expect(permissions.locator('[data-rule="list_chats"]')).toBeVisible();
    await expect(permissions.locator('[data-rule="read_chat"]')).toHaveCount(0);
    await expect(permissions.getByRole('heading', { name: 'New profile', exact: true })).toBeVisible();
    await expect(name).toHaveValue('Support');
    await expect(permissions.getByText('Unsaved changes', { exact: true })).toBeVisible();
    await expect(permissions.getByRole('button', { name: 'Save profile', exact: true })).toBeEnabled();
    expect(profileWrites).toEqual([]);
    await search.fill('read chat');
    await expect(readChat.getByRole('radio', { name: 'Allow', exact: true })).toBeChecked();
    expect(profileWrites).toEqual([]);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('cancelling discard after Escape keeps the profile draft and focus', async () => {
  await withChromiumFixture('permission-escape-draft', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const profileWrites: unknown[] = [];
    page.on('request', (request) => {
      if (request.method() === 'PUT' && new URL(request.url()).pathname === PROFILE_PATH) {
        profileWrites.push(request.postDataJSON());
      }
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    const settings = await openPermissionsSettings(page);
    const permissions = settings.getByRole('tabpanel', { name: 'Permissions', exact: true });
    const profiles = permissions.getByRole('group', { name: 'Profiles', exact: true });

    phase('editing a dirty profile draft');
    await profiles.getByRole('button', { name: 'New profile', exact: true }).click();
    const name = permissions.getByRole('textbox', { name: 'Profile name', exact: true });
    await name.fill('Support');
    const search = permissions.getByRole('searchbox', { name: 'Search rules', exact: true });
    await search.fill('read chat');
    const deny = permissions.locator('[data-rule="read_chat"]').getByRole('radio', { name: 'Deny', exact: true });
    await deny.check();
    await expect(permissions.getByText('Unsaved changes', { exact: true })).toBeVisible();
    await name.focus();
    await expect(name).toBeFocused();

    phase('closing dirty Settings with Escape and cancelling discard');
    await page.keyboard.press('Escape');
    const discard = page.getByRole('dialog', { name: 'Discard unsaved permission changes?', exact: true });
    await expect(discard).toBeVisible();
    await expect(discard.getByRole('button', { name: 'Cancel', exact: true })).toBeFocused();
    await discard.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(discard).toHaveCount(0);
    await expect(settings).toBeVisible();
    await expect(settings.getByRole('tab', { name: 'Permissions', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(permissions.getByRole('heading', { name: 'New profile', exact: true })).toBeVisible();
    await expect(name).toHaveValue('Support');
    await expect(name).toBeFocused();
    await expect(search).toHaveValue('read chat');
    await expect(deny).toBeChecked();
    await expect(permissions.getByText('Unsaved changes', { exact: true })).toBeVisible();
    await expect(permissions.getByRole('button', { name: 'Save profile', exact: true })).toBeEnabled();
    expect(profileWrites).toEqual([]);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  test(`a denied script opens its executor, succeeds after enabling reads and keeps CLI Off (${executionBackend})`, async () => {
    await withChromiumFixture(`permission-executor-recovery-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors }, phase) => {
      const { client, executionDirs } = integration;
      const workerId = client.executorId;
      const executorPath = executorPolicyPath(workerId);
      const workspaceBefore = await client.get<WorkspaceScriptPolicySnapshot>(WORKSPACE_POLICY_PATH);
      const configured = await client.put<WorkspaceScriptPolicySnapshot>(WORKSPACE_POLICY_PATH, {
        ...workspacePolicyRequest(workspaceBefore),
        scriptsEnabled: true,
        scriptDefaults: { ...workspaceBefore.scriptDefaults, list_chats: 'allow' },
      });
      expect(configured).toMatchObject({ scriptsEnabled: true });
      const executorBefore = await client.get<ExecutorScriptPolicySnapshot>(executorPath);
      expect(executorBefore).toMatchObject({
        scriptLimits: { allowWorkspaceReads: false },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });
      const workerLabel = (await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors')).executors
        .find(({ id }) => id === workerId)?.label;
      if (!workerLabel) throw new Error('Missing integration worker');

      phase('running a real script denied by the executor cap');
      const chatId = integration.newChatId();
      const run = directScriptRunner(integration, chatId, 'executor limit script');
      const denied = await run('return list_chats()');
      expect(denied).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' } });
      const scriptResults = async () => {
        const { messages } = await client.getMessages(chatId, { limit: 100 });
        return messages.flatMap(({ message }) => {
          if (message.type !== 'tool-result') return [];
          const content = parseGarconScriptResultContent(message.content);
          return content ? [content] : [];
        });
      };
      const deniedContent = (await scriptResults()).find((content) => content.denialCause === 'executor-limit');
      expect(deniedContent).toMatchObject({
        status: 'error',
        denialCause: 'executor-limit',
        executorId: workerId,
      });

      await page.setViewportSize({ width: 1680, height: 900 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const feed = page.locator('[data-chat-feed-content]');

      phase('opening the captured executor from the denial guidance');
      const failedGroup = feed.getByRole('button', { name: 'Execute garcon-script Script failed', exact: true });
      await expect(failedGroup).toBeVisible();
      await failedGroup.click();
      await expect(feed.getByText('The originating executor does not allow workspace reads.', { exact: true })).toBeVisible();
      await expect(feed.getByText(`${workerLabel} blocks workspace reads for scripts.`, { exact: true })).toBeVisible();
      await feed.getByRole('button', { name: `Review ${workerLabel} permissions`, exact: true }).click();
      const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
      await expect(settings).toBeVisible();
      await expect(settings.getByRole('tab', { name: 'Permissions', exact: true })).toHaveAttribute('aria-selected', 'true');
      const permissions = settings.getByRole('tabpanel', { name: 'Permissions', exact: true });
      const row = permissions.locator(`[data-permission-executor="${workerId}"]`);
      await expect(row).toBeVisible();
      await expect(row).toBeFocused();
      const reads = row.getByRole('switch', { name: `Script workspace reads for ${workerLabel}`, exact: true });
      const cli = row.getByRole('combobox', { name: `CLI access for ${workerLabel}`, exact: true });
      const management = row.getByRole('switch', { name: `Allow executor management for ${workerLabel}`, exact: true });
      await expect(reads).not.toBeChecked();
      await expect(cli).toHaveValue('off');
      await expect(management).toBeDisabled();
      await expect(management).not.toBeChecked();

      phase('enabling only that executor workspace-read cap');
      await reads.click();
      await expect(reads).toBeChecked();
      await row.getByRole('button', { name: `Save ${workerLabel}`, exact: true }).click();
      const widening = row.getByRole('group', { name: `This change widens access on ${workerLabel}`, exact: true });
      await expect(widening).toBeVisible();
      await expect(widening).toContainText(`Allows agent scripts on ${workerLabel} to read workspace chats`);
      await expect(widening).toContainText(
        'This can disclose other chats to the worker account and its model provider.',
      );
      const confirm = widening.getByRole('button', { name: 'Save and widen access', exact: true });
      await expect(confirm).toBeFocused();
      const savedResponse = page.waitForResponse((response) => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === executorPath);
      await confirm.click();
      const response = await savedResponse;
      expect(response.status()).toBe(200);
      expect(response.request().postDataJSON()).toEqual({
        policyRevision: executorBefore.policyRevision,
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });
      await expect(widening).toHaveCount(0);
      await expect(reads).toBeChecked();
      await expect(cli).toHaveValue('off');
      await expect(management).toBeDisabled();
      await expect(management).not.toBeChecked();
      await expect(row.locator('button[aria-expanded]')).toBeFocused();
      expect(await client.get<ExecutorScriptPolicySnapshot>(executorPath)).toMatchObject({
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });

      phase('retrying the script after enabling the cap');
      await page.keyboard.press('Escape');
      await expect(settings).toHaveCount(0);
      const retried = await run('return list_chats()');
      expect(retried).toMatchObject({
        status: 'ok',
        value: { items: expect.arrayContaining([expect.objectContaining({ chat_id: chatId })]) },
      });
      await expect.poll(async () => (await scriptResults()).some((content) => content.status === 'ok')).toBe(true);
      const okGroup = feed.getByRole('button', { name: 'Execute garcon-script', exact: true }).first();
      await expect(okGroup).toBeVisible();
      await okGroup.click();
      const okResult = feed.locator('[data-garcon-script-result="ok"]');
      await expect(okResult).toBeVisible();
      await expect(okResult).toContainText('Value returned');

      phase('confirming CLI remains Off');
      expect(await client.get<ExecutorScriptPolicySnapshot>(executorPath)).toMatchObject({
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });
      expect((await client.get<WorkspaceScriptPolicySnapshot>(WORKSPACE_POLICY_PATH)).cliDefaults)
        .toEqual(workspaceBefore.cliDefaults);
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      const reopened = page.getByRole('dialog', { name: 'Settings', exact: true });
      await reopened.getByRole('tab', { name: 'Permissions', exact: true }).click();
      const reopenedRow = reopened.locator(`[data-permission-executor="${workerId}"]`);
      await expect(reopenedRow.getByRole('combobox', { name: `CLI access for ${workerLabel}`, exact: true })).toHaveValue('off');
      await expect(reopenedRow.getByRole('switch', { name: `Script workspace reads for ${workerLabel}`, exact: true })).toBeChecked();
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 180_000);
}
