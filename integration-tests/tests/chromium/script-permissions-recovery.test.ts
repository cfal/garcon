import { test } from 'bun:test';
import { expect } from 'playwright/test';
import {
  cliPreset, type ChatScriptPolicySnapshot, type ExecutorScriptPolicySnapshot,
} from '../../../contract/script-permissions.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { directScriptRunner, setExecutorScriptRules } from '../../support/garcon-script.js';

const chatPolicyPath = '/api/v1/chats/script-permissions';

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

for (const executionBackend of backendsForTrace(['local', 'remote-controller-dials', 'remote-executor-dials'])) {
  test(`a denied read succeeds in the same session after saving its chat Script choice (${executionBackend})`, async () => {
    await withChromiumFixture(`chat-rule-recovery-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors }, phase) => {
      const { client } = integration;
      const chatId = integration.newChatId();
      const run = directScriptRunner(integration, chatId, 'chat rule');
      const source = `return list_chats(filter="id:${chatId}")["items"][0]["chat_id"]`;
      const path = `${chatPolicyPath}?${new URLSearchParams({ chatId })}`;
      expect(await run(source)).toMatchObject({ status: 'ok', value: chatId });
      const snapshot = await client.get<ChatScriptPolicySnapshot>(path);
      const restricted = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, {
        chatId, transcriptViewId: snapshot.transcriptViewId, agentOwnershipEpoch: snapshot.agentOwnershipEpoch,
        policyRevision: snapshot.policyRevision, chatScriptPermissions: { mode: 'custom', rules: { list_chats: 'deny' } },
      });
      expect(restricted.effective.list_chats.value).toBe('deny');
      expect(await run(source)).toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });

      phase('returning the chat to its executor rules from the composer');
      await page.setViewportSize({ width: 1680, height: 900 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const trigger = page.locator('[data-composer]:visible button[data-chat-script-picker]');
      await expect(trigger).toBeEnabled();
      await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Custom');
      await trigger.click();
      await page.locator('[data-script-permission-choice="executor"]').click();
      await expect(trigger).toBeEnabled();
      await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Use executor settings');
      expect((await client.get<ChatScriptPolicySnapshot>(path)).chatScriptPermissions).toEqual({ mode: 'executor' });
      expect(await run(source)).toMatchObject({ status: 'ok', value: chatId });
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 120_000);
}
