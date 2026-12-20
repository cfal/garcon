import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { cliPreset, type ExecutorScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { directScriptRunner, setExecutorScriptRules } from '../../support/garcon-script.js';

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  test(`a denied read succeeds in the same session after saving its executor rules (${executionBackend})`, async () => {
    await withChromiumFixture(`permission-executor-recovery-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors }) => {
      const { client } = integration;
      const path = `/api/v1/script-permissions/executors/${client.executorId}`;
      const policy = () => client.get<ExecutorScriptPolicySnapshot>(path);
      await setExecutorScriptRules(integration, { list_chats: 'deny' });
      const before = await policy();
      const chatId = integration.newChatId();
      const run = directScriptRunner(integration, chatId, 'executor rule');
      const source = `return list_chats(filter="id:${chatId}")["items"][0]["chat_id"]`;
      expect(await run(source)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' } });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
      await settings.getByRole('tab', { name: 'Executors', exact: true }).click();
      await settings.getByRole('button', { name: 'Permissions for Integration worker' }).click();
      const rule = settings.getByRole('combobox', { name: 'List chats', exact: true });
      await expect(rule).toHaveValue('deny');
      await rule.selectOption('allow');
      await page.keyboard.press('Escape');
      const discard = page.getByRole('dialog', { name: 'Discard unsaved permission changes?' });
      await expect(discard.getByRole('button', { name: 'Cancel' })).toBeFocused();
      await discard.getByRole('button', { name: 'Cancel' }).click();
      await expect(rule).toHaveValue('allow');
      expect(await policy()).toEqual(before);
      await settings.locator('button[type="submit"][form]').filter({ hasText: /^Save$/ }).click();
      await expect(rule).toHaveCount(0);
      const after = await policy();
      expect(after.script.rules).toEqual({ ...before.script.rules, list_chats: 'allow' });
      expect(after.effectiveCliPermissions.rules).toEqual(cliPreset('off'));
      expect(await run(source)).toMatchObject({ status: 'ok', value: chatId });
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 120_000);
}
