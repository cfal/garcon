import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { ExecutorScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('CLI mode is saved on the selected worker and never changes its binding', async () => {
  await withChromiumFixture('executor-cli-permissions', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client } = integration;
    const endpoint = `/api/v1/script-permissions/executors/${client.executorId}`;
    const worker = async () => (await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors'))
      .executors.find(({ id }) => id === client.executorId);
    const initialWorker = await worker();
    expect(initialWorker?.availability).toBe('ready');
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Executors', exact: true }).click();
    await settings.getByRole('button', { name: 'CLI permissions: Integration worker', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'CLI permissions', exact: true });
    const mode = dialog.getByRole('combobox', { name: 'Mode', exact: true });
    const initial = await client.get<ExecutorScriptPolicySnapshot>(endpoint);
    await expect(mode).toHaveValue(initial.cliPermissions.mode);
    await mode.selectOption('custom');
    await dialog.getByRole('button', { name: 'Use read-only rules', exact: true }).click();
    await expect(dialog.getByRole('combobox', { name: 'Execution scope', exact: true })).toHaveValue('this-executor');
    await expect(dialog.getByRole('option', { name: 'Ask', exact: true })).toHaveCount(0);
    expect((await client.get<ExecutorScriptPolicySnapshot>(endpoint)).policyRevision).toBe(initial.policyRevision);

    await dialog.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    const saved = await client.get<ExecutorScriptPolicySnapshot>(endpoint);
    expect(saved).toMatchObject({
      executorId: client.executorId,
      scriptLimits: initial.scriptLimits,
      allowExecutorManagement: initial.allowExecutorManagement,
      cliPermissions: {
        mode: 'custom',
        scope: 'this-executor',
        rules: { chat_metadata: 'allow', execution: 'deny', workspace_read: 'deny', write_tickets: 'deny' },
      },
    });
    expect(saved.policyRevision).not.toBe(initial.policyRevision);
    expect(await worker()).toMatchObject({ instanceId: initialWorker?.instanceId, availability: 'ready' });

    await settings.getByRole('button', { name: 'CLI permissions: Integration worker', exact: true }).click();
    await expect(mode).toHaveValue('custom');
    await expect(dialog.getByRole('combobox', { name: 'Start and resume', exact: true })).toHaveValue('deny');
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'remote-controller-dials' });
}, 120_000);
