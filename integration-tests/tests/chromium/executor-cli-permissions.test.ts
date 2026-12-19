import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import type { ExecutorScriptPolicySnapshot, ScriptPermissionValue, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';

const WORKSPACE_POLICY_PATH = '/api/v1/script-permissions/workspace';
const executorPolicyPath = (executorId: string) => `/api/v1/script-permissions/executors/${executorId}`;
const WORKER_LABEL = 'Integration worker';
const OFFLINE_LABEL = 'Offline worker';
const CUSTOM_RULES = {
  chat_metadata: 'allow',
  transcripts: 'allow',
  workspace_read: 'deny',
  execution: 'allow',
  control: 'deny',
  provider_permissions: 'deny',
  read_schedules: 'allow',
  write_schedules: 'deny',
  read_tickets: 'allow',
  write_tickets: 'deny',
  maintenance: 'deny',
} as const;
const OFFLINE_RULES = { ...CUSTOM_RULES, transcripts: 'deny', execution: 'deny' } as const;
const GLOBAL_RULES = {
  chat_metadata: 'allow',
  transcripts: 'allow',
  workspace_read: 'deny',
  execution: 'deny',
  control: 'deny',
  provider_permissions: 'deny',
  read_schedules: 'deny',
  write_schedules: 'deny',
  read_tickets: 'deny',
  write_tickets: 'deny',
  maintenance: 'deny',
} as const;
const ALL_ALLOW = Object.fromEntries(
  Object.keys(CUSTOM_RULES).map((key) => [key, 'allow' as const]),
) as Record<string, ScriptPermissionValue>;
const ALL_DENY = Object.fromEntries(
  Object.keys(CUSTOM_RULES).map((key) => [key, 'deny' as const]),
) as Record<string, ScriptPermissionValue>;

function rowFor(settings: Locator, executorId: string): Locator {
  return settings.locator(`[data-permission-executor="${executorId}"]`);
}

function readsSwitch(row: Locator, label: string): Locator {
  return row.getByRole('switch', { name: `Script workspace reads for ${label}`, exact: true });
}

function cliModeSelect(row: Locator, label: string): Locator {
  return row.getByRole('combobox', { name: `CLI access for ${label}`, exact: true });
}

function managementSwitch(row: Locator, label: string): Locator {
  return row.getByRole('switch', { name: `Allow executor management for ${label}`, exact: true });
}

async function openPermissionsSettings(page: Page): Promise<Locator> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
  await settings.getByRole('tab', { name: 'Permissions', exact: true }).click();
  return settings;
}

for (const executionBackend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`Executor permissions table edits caps, CLI scope, management and offline hosts (${executionBackend})`, async () => {
    await withChromiumFixture(`executor-cli-permissions-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors, withExpectedConsoleErrors }, phase) => {
      const { client } = integration;
      const workerId = client.executorId;
      const workerEndpoint = executorPolicyPath(workerId);
      const offline = await client.post<{ id: string }>('/api/v1/executors', {
        label: OFFLINE_LABEL, direction: 'executor-connects',
      });
      const offlineEndpoint = executorPolicyPath(offline.id);
      const offlineRoutePattern = `**${offlineEndpoint}`;
      const executorList = async () => (await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors')).executors;
      const worker = async () => (await executorList()).find(({ id }) => id === workerId);
      const initialWorker = await worker();
      expect(initialWorker?.availability).toBe('ready');
      const workspacePolicy = () => client.get<WorkspaceScriptPolicySnapshot>(WORKSPACE_POLICY_PATH);
      const before = await workspacePolicy();
      const savedWorkspace = await client.put<WorkspaceScriptPolicySnapshot>(WORKSPACE_POLICY_PATH, {
        ...workspacePolicyRequest(before),
        scriptsEnabled: true,
        cliDefaults: { rules: { chat_metadata: 'allow', transcripts: 'allow' }, scope: 'all-executors' },
      });
      expect(savedWorkspace.scriptsEnabled).toBe(true);
      expect(savedWorkspace.localScriptLimits).toEqual(before.localScriptLimits);
      const initialWorkerPolicy = await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint);
      expect(initialWorkerPolicy.scriptLimits.allowWorkspaceReads).toBe(false);
      expect(initialWorkerPolicy.cliPermissions).toEqual({ mode: 'off' });
      expect(initialWorkerPolicy.allowExecutorManagement).toBe(false);
      const initialOfflinePolicy = await client.get<ExecutorScriptPolicySnapshot>(offlineEndpoint);
      expect(initialOfflinePolicy.cliPermissions).toEqual({ mode: 'off' });

      const policyWrites: { path: string; body: Record<string, unknown> }[] = [];
      page.on('request', (request) => {
        if (request.method() !== 'PUT') return;
        const path = new URL(request.url()).pathname;
        if (!path.startsWith('/api/v1/script-permissions/')) return;
        policyWrites.push({ path, body: request.postDataJSON() as Record<string, unknown> });
      });
      const saveRow = async (row: Locator, label: string, path: string, review: boolean) => {
        const index = policyWrites.length;
        const saved = page.waitForResponse((response) => response.request().method() === 'PUT'
          && new URL(response.url()).pathname === path);
        await row.getByRole('button', { name: `Save ${label}`, exact: true }).click();
        if (review) {
          await expect(row.getByRole('group', { name: `This change widens access on ${label}`, exact: true })).toBeVisible();
          await expect(row.getByRole('button', { name: 'Save and widen access', exact: true })).toBeFocused();
          expect(policyWrites.length).toBe(index);
          await page.keyboard.press('Enter');
        }
        expect((await saved).status()).toBe(200);
        await expect.poll(() => policyWrites.length).toBe(index + 1);
        return policyWrites[index]!;
      };

      phase('opening the Permissions table');
      await page.goto(integration.garcon.baseUrl);
      const settings = await openPermissionsSettings(page);
      const rows = settings.locator('[data-permission-executor]');
      await expect(rows.first()).toHaveAttribute('data-permission-executor', 'local');
      const localRow = rowFor(settings, 'local');
      const workerRow = rowFor(settings, workerId);
      const offlineRow = rowFor(settings, offline.id);
      await expect(localRow).toContainText('Private');
      await expect(localRow).toContainText('Not available');
      await expect(readsSwitch(localRow, 'Local')).not.toBeChecked();
      await expect(workerRow).toContainText('Ready');
      await expect(offlineRow).toContainText('Waiting for connection');
      await expect(readsSwitch(workerRow, WORKER_LABEL)).not.toBeChecked();
      await expect(cliModeSelect(workerRow, WORKER_LABEL)).toHaveValue('off');
      await expect(managementSwitch(workerRow, WORKER_LABEL)).toBeDisabled();
      await expect(cliModeSelect(offlineRow, OFFLINE_LABEL)).toHaveValue('off');

      phase('reviewing and confirming the worker workspace-read cap');
      await readsSwitch(workerRow, WORKER_LABEL).click();
      await expect(readsSwitch(workerRow, WORKER_LABEL)).toBeChecked();
      expect(policyWrites).toHaveLength(0);
      await workerRow.getByRole('button', { name: `Save ${WORKER_LABEL}`, exact: true }).click();
      const readsReview = workerRow.getByRole('group', { name: `This change widens access on ${WORKER_LABEL}`, exact: true });
      await expect(readsReview).toBeVisible();
      await expect(readsReview).toContainText(`Allows agent scripts on ${WORKER_LABEL} to read workspace chats and, when rules allow, manage chats, add rows to other chats and change schedules.`);
      await expect(workerRow.getByRole('button', { name: 'Save and widen access', exact: true })).toBeFocused();
      expect(policyWrites).toHaveLength(0);
      await workerRow.getByRole('button', { name: 'Back to editing', exact: true }).click();
      await expect(workerRow.getByRole('button', { name: `Save ${WORKER_LABEL}`, exact: true })).toBeFocused();
      expect(policyWrites).toHaveLength(0);
      const readsWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, true);
      expect(Object.keys(readsWrite.body).sort()).toEqual(['allowExecutorManagement', 'cliPermissions', 'policyRevision', 'scriptLimits']);
      expect(readsWrite.body).toMatchObject({
        policyRevision: initialWorkerPolicy.policyRevision,
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });
      await expect.poll(async () => (await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).scriptLimits)
        .toEqual({ allowWorkspaceReads: true });

      phase('editing custom CLI scope and segmented rules');
      await cliModeSelect(workerRow, WORKER_LABEL).selectOption('custom');
      const scopeSelect = workerRow.getByRole('combobox', { name: 'Execution scope', exact: true });
      await expect(scopeSelect).toHaveValue('this-executor');
      for (const summary of ['Chats (3)', 'Execution (3)', 'Scheduling (2)', 'Tickets (2)', 'Maintenance (1)']) {
        await workerRow.getByText(summary, { exact: true }).click();
      }
      await expect(workerRow.getByRole('radio')).toHaveCount(33);
      await expect(workerRow.getByRole('radio', { name: 'Ask', exact: true })).toHaveCount(0);
      await workerRow.getByRole('button', { name: 'Use read-only rules', exact: true }).click();
      await expect(workerRow.getByRole('group', { name: 'Transcripts, search and exports', exact: true })
        .getByRole('radio', { name: 'Allow', exact: true })).toBeChecked();
      await expect(workerRow.getByRole('group', { name: 'Workspace-wide reads', exact: true })
        .getByRole('radio', { name: 'Deny', exact: true })).toBeChecked();
      const executionGroup = workerRow.getByRole('group', { name: 'Start and resume', exact: true });
      const denyRadio = executionGroup.getByRole('radio', { name: 'Deny', exact: true });
      await expect(denyRadio).toBeChecked();
      await denyRadio.focus();
      await page.keyboard.press('ArrowLeft');
      const allowRadio = executionGroup.getByRole('radio', { name: 'Allow', exact: true });
      await expect(allowRadio).toBeChecked();
      await expect(allowRadio).toBeFocused();
      expect(policyWrites).toHaveLength(1);
      const customWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, true);
      expect(customWrite.body).toMatchObject({
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'custom', scope: 'this-executor', rules: CUSTOM_RULES },
        allowExecutorManagement: false,
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        cliPermissions: { mode: 'custom', scope: 'this-executor', rules: CUSTOM_RULES },
        effectiveCliPermissions: { scope: 'this-executor', allowsManagement: false, rules: CUSTOM_RULES },
      });

      phase('widening CLI target scope');
      await scopeSelect.selectOption('all-executors');
      const scopeWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, true);
      expect(scopeWrite.body).toMatchObject({
        cliPermissions: { mode: 'custom', scope: 'all-executors', rules: CUSTOM_RULES },
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        cliPermissions: { mode: 'custom', scope: 'all-executors', rules: CUSTOM_RULES },
        effectiveCliPermissions: { scope: 'all-executors', allowsManagement: false, rules: CUSTOM_RULES },
      });

      phase('following workspace CLI defaults in Global mode');
      await cliModeSelect(workerRow, WORKER_LABEL).selectOption('global');
      const globalWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, false);
      expect(globalWrite.body).toMatchObject({
        cliPermissions: { mode: 'global' }, reviewedCliDefaults: savedWorkspace.cliDefaults,
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        cliPermissions: { mode: 'global' },
        effectiveCliPermissions: { scope: 'all-executors', allowsManagement: false, rules: GLOBAL_RULES },
      });

      phase('granting Full without management, then management independently');
      await cliModeSelect(workerRow, WORKER_LABEL).selectOption('full');
      const fullWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, true);
      expect(fullWrite.body).toMatchObject({
        cliPermissions: { mode: 'full' }, allowExecutorManagement: false, reviewedCliDefaults: savedWorkspace.cliDefaults,
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        cliPermissions: { mode: 'full' },
        allowExecutorManagement: false,
        effectiveCliPermissions: { scope: 'all-executors', allowsManagement: false, rules: ALL_ALLOW },
      });
      await expect(managementSwitch(workerRow, WORKER_LABEL)).not.toBeChecked();
      await managementSwitch(workerRow, WORKER_LABEL).click();
      await expect(managementSwitch(workerRow, WORKER_LABEL)).toBeChecked();
      const managementReview = workerRow.getByRole('group', { name: `This change widens access on ${WORKER_LABEL}`, exact: true });
      const managementIndex = policyWrites.length;
      await workerRow.getByRole('button', { name: `Save ${WORKER_LABEL}`, exact: true }).click();
      await expect(managementReview).toBeVisible();
      await expect(managementReview).toContainText('Turns on executor management through garcon-cli.');
      await expect(workerRow.getByRole('button', { name: 'Save and widen access', exact: true })).toBeFocused();
      expect(policyWrites.length).toBe(managementIndex);
      const managementSaved = page.waitForResponse((response) => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === workerEndpoint);
      await page.keyboard.press('Enter');
      expect((await managementSaved).status()).toBe(200);
      await expect.poll(() => policyWrites.length).toBe(managementIndex + 1);
      expect(policyWrites[managementIndex]!.body).toMatchObject({
        cliPermissions: { mode: 'full' },
        allowExecutorManagement: true,
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        cliPermissions: { mode: 'full' },
        allowExecutorManagement: true,
        effectiveCliPermissions: { scope: 'all-executors', allowsManagement: true, rules: ALL_ALLOW },
      });

      phase('disabling CLI while retaining the management preference');
      await cliModeSelect(workerRow, WORKER_LABEL).selectOption('off');
      await expect(managementSwitch(workerRow, WORKER_LABEL)).toBeDisabled();
      await expect(managementSwitch(workerRow, WORKER_LABEL)).toBeChecked();
      await expect(workerRow).toContainText('Executor management stays stored while CLI access is Off.');
      const offWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, false);
      expect(offWrite.body).toMatchObject({ cliPermissions: { mode: 'off' }, allowExecutorManagement: true });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: true,
        effectiveCliPermissions: { scope: 'this-executor', allowsManagement: false, rules: ALL_DENY },
      });
      await expect(managementSwitch(workerRow, WORKER_LABEL)).toBeDisabled();
      await expect(managementSwitch(workerRow, WORKER_LABEL)).toBeChecked();

      phase('reviewing a conflicting external policy change');
      await readsSwitch(workerRow, WORKER_LABEL).click();
      await expect(readsSwitch(workerRow, WORKER_LABEL)).not.toBeChecked();
      const externalBase = await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint);
      const external = await client.put<ExecutorScriptPolicySnapshot>(workerEndpoint, {
        policyRevision: externalBase.policyRevision,
        scriptLimits: externalBase.scriptLimits,
        cliPermissions: externalBase.cliPermissions,
        allowExecutorManagement: false,
      });
      expect(external.allowExecutorManagement).toBe(false);
      expect(external.policyRevision).not.toBe(externalBase.policyRevision);
      await withExpectedConsoleErrors(['Failed to load resource: the server responded with a status of 409 (Conflict)'], async () => {
        const conflict = page.waitForResponse((response) => response.request().method() === 'PUT'
          && new URL(response.url()).pathname === workerEndpoint);
        await workerRow.getByRole('button', { name: `Save ${WORKER_LABEL}`, exact: true }).click();
        expect((await conflict).status()).toBe(409);
        await expect(workerRow.getByText(
          `The saved policy for ${WORKER_LABEL} changed while you were editing. Review the updated policy before saving your draft.`,
          { exact: true },
        )).toBeVisible();
        await expect(readsSwitch(workerRow, WORKER_LABEL)).not.toBeChecked();
      });
      await workerRow.getByRole('button', { name: 'Accept updated policy', exact: true }).click();
      const mergeWrite = await saveRow(workerRow, WORKER_LABEL, workerEndpoint, false);
      expect(mergeWrite.body).toMatchObject({
        scriptLimits: { allowWorkspaceReads: false },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        scriptLimits: { allowWorkspaceReads: false },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });
      const workspaceAfterWorker = await workspacePolicy();
      expect(workspaceAfterWorker).toMatchObject({
        policyRevision: savedWorkspace.policyRevision,
        scriptsEnabled: true,
        scriptDefaults: savedWorkspace.scriptDefaults,
        localScriptLimits: savedWorkspace.localScriptLimits,
        cliDefaults: savedWorkspace.cliDefaults,
      });

      phase('editing an offline host policy');
      await expect(readsSwitch(offlineRow, OFFLINE_LABEL)).not.toBeChecked();
      await readsSwitch(offlineRow, OFFLINE_LABEL).click();
      await cliModeSelect(offlineRow, OFFLINE_LABEL).selectOption('custom');
      await expect(offlineRow.getByRole('combobox', { name: 'Execution scope', exact: true })).toHaveValue('this-executor');
      await offlineRow.getByRole('button', { name: 'Use read-only rules', exact: true }).click();
      await offlineRow.getByText('Chats (3)', { exact: true }).click();
      await offlineRow.getByRole('group', { name: 'Transcripts, search and exports', exact: true })
        .getByRole('radio', { name: 'Deny', exact: true }).check();
      const offlineWrite = await saveRow(offlineRow, OFFLINE_LABEL, offlineEndpoint, true);
      expect(offlineWrite.body).toMatchObject({
        policyRevision: initialOfflinePolicy.policyRevision,
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'custom', scope: 'this-executor', rules: OFFLINE_RULES },
        allowExecutorManagement: false,
      });
      expect(await client.get<ExecutorScriptPolicySnapshot>(offlineEndpoint)).toMatchObject({
        executorId: offline.id,
        scriptLimits: { allowWorkspaceReads: true },
        cliPermissions: { mode: 'custom', scope: 'this-executor', rules: OFFLINE_RULES },
        allowExecutorManagement: false,
      });
      expect((await executorList()).find(({ id }) => id === offline.id)?.availability).toBe('offline');
      expect((await workspacePolicy()).policyRevision).toBe(savedWorkspace.policyRevision);

      phase('reloading persisted table state');
      await page.reload();
      const reloaded = await openPermissionsSettings(page);
      const workerReloaded = rowFor(reloaded, workerId);
      const offlineReloaded = rowFor(reloaded, offline.id);
      await expect(readsSwitch(workerReloaded, WORKER_LABEL)).not.toBeChecked();
      await expect(cliModeSelect(workerReloaded, WORKER_LABEL)).toHaveValue('off');
      await expect(managementSwitch(workerReloaded, WORKER_LABEL)).toBeDisabled();
      await expect(readsSwitch(offlineReloaded, OFFLINE_LABEL)).toBeChecked();
      await expect(cliModeSelect(offlineReloaded, OFFLINE_LABEL)).toHaveValue('custom');
      await offlineReloaded.getByRole('button', { name: `Edit CLI rules for ${OFFLINE_LABEL}`, exact: true }).click();
      await expect(offlineReloaded.getByRole('combobox', { name: 'Execution scope', exact: true })).toHaveValue('this-executor');
      await offlineReloaded.getByText('Chats (3)', { exact: true }).click();
      await expect(offlineReloaded.getByRole('group', { name: 'Transcripts, search and exports', exact: true })
        .getByRole('radio', { name: 'Deny', exact: true })).toBeChecked();

      phase('keeping an unknown policy distinct from Off');
      await page.route(offlineRoutePattern, (route) => route.fulfill({
        status: 503,
        contentType: 'application/json',
        body: JSON.stringify({
          error: 'Synthetic policy unavailable',
          errorCode: 'SCRIPT_POLICY_UNAVAILABLE',
          retryable: true,
        }),
      }));
      let unknownSettings!: Locator;
      let offlineUnknown!: Locator;
      await withExpectedConsoleErrors(['Failed to load resource: the server responded with a status of 503 (Service Unavailable)'], async () => {
        await page.reload();
        unknownSettings = await openPermissionsSettings(page);
        offlineUnknown = rowFor(unknownSettings, offline.id);
        await expect(offlineUnknown.getByText('Unknown', { exact: true })).toHaveCount(3);
        await expect(offlineUnknown.getByRole('combobox')).toHaveCount(0);
        await expect(offlineUnknown.locator('option[value="off"]')).toHaveCount(0);
        await expect(offlineUnknown.getByRole('alert')).toContainText(/Synthetic policy unavailable|could not be loaded/i);
        await expect(offlineUnknown.getByRole('button', { name: 'Reload policy', exact: true })).toBeVisible();
      });
      await page.unroute(offlineRoutePattern);
      await offlineUnknown.getByRole('button', { name: 'Reload policy', exact: true }).click();
      await expect(cliModeSelect(offlineUnknown, OFFLINE_LABEL)).toHaveValue('custom');
      await expect(readsSwitch(offlineUnknown, OFFLINE_LABEL)).toBeChecked();

      phase('confirming the Local workspace-read cap change');
      const localSettings = unknownSettings;
      const localRowCurrent = rowFor(localSettings, 'local');
      const workspaceBeforeLocal = await workspacePolicy();
      await expect(readsSwitch(localRowCurrent, 'Local')).not.toBeChecked();
      const localWrites = policyWrites.length;
      await readsSwitch(localRowCurrent, 'Local').click();
      const localConfirm = localRowCurrent.getByRole('button', { name: 'Confirm and apply', exact: true });
      await expect(localRowCurrent.getByText('Confirm Local workspace reads change', { exact: true })).toBeVisible();
      await expect(localConfirm).toBeFocused();
      expect(policyWrites.length).toBe(localWrites);
      const workspaceSaved = page.waitForResponse((response) => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === WORKSPACE_POLICY_PATH);
      await page.keyboard.press('Enter');
      expect((await workspaceSaved).status()).toBe(200);
      await expect.poll(() => policyWrites.length).toBe(localWrites + 1);
      const localWrite = policyWrites[localWrites]!;
      expect(localWrite.path).toBe(WORKSPACE_POLICY_PATH);
      expect(Object.keys(localWrite.body).sort()).toEqual([
        'cliDefaults', 'configureScriptPolicy', 'localScriptLimits', 'policyRevision', 'scriptDefaults', 'scriptsEnabled',
      ]);
      expect(localWrite.body).toMatchObject({ localScriptLimits: { allowWorkspaceReads: true } });
      const workspaceAfterLocal = await workspacePolicy();
      expect(workspaceAfterLocal.localScriptLimits).toEqual({ allowWorkspaceReads: true });
      expect(workspaceAfterLocal.policyRevision).not.toBe(workspaceBeforeLocal.policyRevision);
      await expect(readsSwitch(localRowCurrent, 'Local')).toBeChecked();
      expect(await client.get<ExecutorScriptPolicySnapshot>(workerEndpoint)).toMatchObject({
        scriptLimits: { allowWorkspaceReads: false },
        cliPermissions: { mode: 'off' },
        allowExecutorManagement: false,
      });

      expect(await worker()).toMatchObject({ instanceId: initialWorker?.instanceId, availability: 'ready' });
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 180_000);
}
