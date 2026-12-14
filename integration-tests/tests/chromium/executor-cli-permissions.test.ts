import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { ExecutorScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('CLI mode and script workspace reads survive reload on the selected worker without changing its binding', async () => {
  await withChromiumFixture('executor-cli-permissions', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client } = integration;
    const endpoint = `/api/v1/script-permissions/executors/${client.executorId}`;
    const worker = async () => (await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors'))
      .executors.find(({ id }) => id === client.executorId);
    const initialWorker = await worker();
    expect(initialWorker?.availability).toBe('ready');
    const workspacePolicy = () => client.get<WorkspaceScriptPolicySnapshot>('/api/v1/script-permissions/workspace');
    const { localScriptLimits } = await workspacePolicy();
    await page.goto(integration.garcon.baseUrl);
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    const openWorkerPolicy = async () => {
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      await settings.getByRole('tab', { name: 'Executors', exact: true }).click();
      await settings.getByRole('button', { name: 'CLI permissions: Integration worker', exact: true }).click();
    };
    await openWorkerPolicy();
    const dialog = page.getByRole('dialog', { name: 'CLI permissions', exact: true });
    const mode = dialog.getByRole('combobox', { name: 'Mode', exact: true });
    const scriptReads = dialog.getByRole('switch', { name: 'Allow workspace reads for scripts on this executor', exact: true });
    const initial = await client.get<ExecutorScriptPolicySnapshot>(endpoint);
    await expect(mode).toHaveValue(initial.cliPermissions.mode);
    expect(initial.scriptLimits.allowWorkspaceReads).toBe(false);
    await expect(scriptReads).not.toBeChecked();
    await scriptReads.click();
    await expect(scriptReads).toBeChecked();
    await mode.selectOption('custom');
    await dialog.getByRole('button', { name: 'Use read-only rules', exact: true }).click();
    await expect(dialog.getByRole('combobox', { name: 'Execution scope', exact: true })).toHaveValue('this-executor');
    await expect(dialog.getByRole('option', { name: 'Ask', exact: true })).toHaveCount(0);
    expect(await client.get<ExecutorScriptPolicySnapshot>(endpoint)).toMatchObject({
      policyRevision: initial.policyRevision,
      scriptLimits: initial.scriptLimits,
    });

    await dialog.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    const saved = await client.get<ExecutorScriptPolicySnapshot>(endpoint);
    expect(saved).toMatchObject({
      executorId: client.executorId,
      scriptLimits: { allowWorkspaceReads: true },
      allowExecutorManagement: initial.allowExecutorManagement,
      cliPermissions: {
        mode: 'custom',
        scope: 'this-executor',
        rules: { chat_metadata: 'allow', execution: 'deny', workspace_read: 'deny', write_tickets: 'deny' },
      },
    });
    expect(saved.policyRevision).not.toBe(initial.policyRevision);
    expect((await workspacePolicy()).localScriptLimits).toEqual(localScriptLimits);

    await page.reload();
    await openWorkerPolicy();
    await expect(scriptReads).toBeChecked();
    await expect(mode).toHaveValue('custom');
    await expect(dialog.getByRole('combobox', { name: 'Start and resume', exact: true })).toHaveValue('deny');
    expect(await worker()).toMatchObject({ instanceId: initialWorker?.instanceId, availability: 'ready' });
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'remote-controller-dials' });
}, 120_000);
