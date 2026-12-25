import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { Page } from 'playwright';
import { SCRIPT_PERMISSION_KEYS, cliPreset, scriptPreset, type ExecutorScriptPolicySnapshot, type WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { setExecutorCliPolicy } from '../../support/cli-fixture.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';

const WORKSPACE_POLICY_PATH = '/api/v1/script-permissions/workspace';
const executorPolicyPath = (executorId: string) => `/api/v1/script-permissions/executors/${executorId}`;
const WORKER_LABEL = 'Integration worker';
const OFFLINE_LABEL = 'Offline worker';
async function openPermissionsSettings(page: Page) {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
  await settings.getByRole('tab', { name: 'Executors', exact: true }).click();
  return settings;
}

for (const executionBackend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`Executor permissions table edits Script rules, CLI scope, management and offline hosts (${executionBackend})`, async () => {
    await withChromiumFixture(`executor-cli-permissions-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors, withExpectedConsoleErrors }, phase) => {
      const { client } = integration;
      const workerId = client.executorId;
      const workerEndpoint = executorPolicyPath(workerId);
      const offline = await client.post<{ id: string }>('/api/v1/executors', {
        label: OFFLINE_LABEL, direction: 'executor-connects',
      });
      const offlineEndpoint = executorPolicyPath(offline.id);
      const executorList = async () => (await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors')).executors;
      const worker = async () => (await executorList()).find(({ id }) => id === workerId);
      const initialWorker = await worker();
      expect(initialWorker?.availability).toBe('ready');
      const workspacePolicy = () => client.get<WorkspaceScriptPolicySnapshot>(WORKSPACE_POLICY_PATH);
      const before = await workspacePolicy();
      await page.goto(integration.garcon.baseUrl);
      await dismissNewChatLanding(page);
      const settings = await openPermissionsSettings(page);
      const open = async (label: string) => {
        await settings.getByRole('button', { name: `Permissions for ${label}`, exact: true }).click();
        await expect(form).toBeVisible();
      };
      const form = settings.locator('form').filter({ has: page.getByRole('heading', { name: 'Script rules' }) });
      const script = form.locator('section').filter({ hasText: 'Script rules' });
      const cli = form.locator('section').filter({ hasText: 'CLI rules' });
      const submit = settings.locator('button[type="submit"][form]').filter({ hasText: /^Save$/ });
      const save = async () => {
        await submit.click();
        await expect(form).toHaveCount(0);
      };
      const scriptPresetControl = script.getByLabel('Preset');
      const cliPresetControl = cli.getByLabel('Preset');
      const workerPolicy = () => client.get<ExecutorScriptPolicySnapshot>(workerEndpoint);
      const initial = await workerPolicy();
      phase('choosing independent scopes and editing individual actions');
      await open(WORKER_LABEL);
      await expect(scriptPresetControl).toHaveValue('privileged');
      await expect(cliPresetControl).toHaveValue('off');
      await expect(script.getByLabel('Read and search chats')).toHaveValue('allow');
      await expect(script.locator('option[value="ask"]')).toHaveCount(SCRIPT_PERMISSION_KEYS.length);
      await expect(cli.locator('option[value="ask"]')).toHaveCount(0);
      expect(await scriptPresetControl.locator('option').allTextContents()).toEqual([
        'Off', 'Read-only', 'Standard', 'Privileged', 'Custom',
      ]);
      expect(await cliPresetControl.locator('option').allTextContents()).toEqual([
        'Off', 'Read-only', 'Privileged', 'Admin', 'Custom',
      ]);
      for (const preset of ['privileged', 'off', 'standard'] as const) {
        await scriptPresetControl.selectOption(preset);
        await expect(script.getByRole('combobox', { name: 'Start, resume and stop child chats', exact: true })).toHaveValue(scriptPreset(preset).run_child_chats ?? 'deny');
      }
      await script.getByRole('combobox', { name: 'Start, resume and stop child chats', exact: true }).selectOption('deny');
      await expect(scriptPresetControl).toHaveValue('custom');
      await script.getByRole('radio', { name: /^Direct access/ }).check();
      await cliPresetControl.selectOption('read-only');
      await cli.getByLabel('Start and resume').selectOption('allow');
      await expect(cliPresetControl).toHaveValue('custom');
      await cli.getByRole('radio', { name: /^All executors/ }).check();
      await form.getByLabel('Allow executor administration').check();
      expect(await workerPolicy()).toEqual(initial);
      await save();
      const saved = await workerPolicy();
      expect(saved.script).toEqual({ scope: 'direct', limit: { rules: { ...scriptPreset('standard'), run_child_chats: 'deny' } } });
      expect(saved.effectiveCliPermissions).toEqual({
        scope: 'all-executors', allowsManagement: true,
        rules: { ...cliPreset('read-only'), execution: 'allow', workspace_read: 'allow' },
      });

      phase('saving rules while the executor is unavailable');
      await page.setViewportSize({ width: 390, height: 844 });
      const touch = await page.context().newCDPSession(page);
      await touch.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
      await open(OFFLINE_LABEL);
      await expect(scriptPresetControl).toBeVisible();
      await expect(cliPresetControl).toBeVisible();
      for (const section of [script, cli]) {
        const sizes = await section.locator('select:visible').evaluateAll(controls =>
          controls.map(control => Number.parseFloat(getComputedStyle(control).fontSize)),
        );
        expect(sizes.length).toBeGreaterThan(1);
        expect(Math.min(...sizes)).toBeGreaterThanOrEqual(16);
      }
      await touch.send('Emulation.setTouchEmulationEnabled', { enabled: false });
      await touch.detach();
      await scriptPresetControl.selectOption('privileged');
      await cliPresetControl.selectOption('admin');
      await cli.getByRole('radio', { name: /^Direct access/ }).check();
      await save();
      const unavailable = await client.get<ExecutorScriptPolicySnapshot>(offlineEndpoint);
      expect(unavailable.script).toEqual({ scope: 'this-executor', limit: 'privileged' });
      expect(unavailable.effectiveCliPermissions).toEqual({
        scope: 'all-executors', rules: cliPreset('admin'), allowsManagement: false,
      });
      await open('Local');
      await expect(cli.getByRole('combobox')).toHaveCount(0);
      await expect(scriptPresetControl).toHaveValue('privileged');
      await scriptPresetControl.selectOption('read-only');
      await save();
      expect((await workspacePolicy()).initialScript).toEqual(before.initialScript);
      expect((await workspacePolicy()).localScript).toEqual({ scope: before.localScript.scope, limit: 'read-only' });
      expect(await workerPolicy()).toEqual(saved);
      expect(await worker()).toMatchObject({ instanceId: initialWorker?.instanceId, availability: 'ready' });

      phase('keeping CLI Privileged apart from Admin and executor administration');
      const management = form.getByLabel('Allow executor administration');
      await setExecutorCliPolicy(client, offline.id, { mode: 'custom', rules: cliPreset('privileged') }, true);
      await open(OFFLINE_LABEL);
      await expect(cliPresetControl).toHaveValue('custom');
      await expect(management).toBeChecked();
      await expect(cli.getByLabel('Workspace maintenance')).toHaveValue('deny');
      await management.uncheck();
      await expect(cliPresetControl).toHaveValue('privileged');
      await management.check();
      await expect(cliPresetControl).toHaveValue('custom');
      await cliPresetControl.selectOption('admin');
      await expect(cliPresetControl).toHaveValue('admin');
      await expect(management).toBeChecked();
      await expect(cli.getByLabel('Workspace maintenance')).toHaveValue('allow');
      await cliPresetControl.selectOption('privileged');
      await expect(cliPresetControl).toHaveValue('privileged');
      await expect(management).not.toBeChecked();
      await expect(cli.getByLabel('Workspace maintenance')).toHaveValue('deny');
      await expect(cli.getByLabel('Start and resume chats')).toHaveValue('allow');
      await save();
      const privileged = await client.get<ExecutorScriptPolicySnapshot>(offlineEndpoint);
      expect(privileged.allowExecutorManagement).toBe(false);
      expect(privileged.effectiveCliPermissions).toEqual({
        scope: 'this-executor', rules: cliPreset('privileged'), allowsManagement: false,
      });
      phase('keeping an unsaved draft when another editor changes the worker');
      await open(WORKER_LABEL);
      await cliPresetControl.selectOption('off');
      await setExecutorScriptRules(integration, { read_chats: 'deny' });
      const concurrent = await workerPolicy();
      await withExpectedConsoleErrors(['Failed to load resource: the server responded with a status of 409 (Conflict)'], async () => {
        const rejected = page.waitForResponse(response => response.request().method() === 'PUT'
          && new URL(response.url()).pathname === workerEndpoint);
        await submit.click();
        expect((await rejected).status()).toBe(409);
        await expect(settings.getByRole('alert')).toBeVisible();
      });
      await expect(cliPresetControl).toHaveValue('off');
      expect(await workerPolicy()).toEqual(concurrent);
      expect(concurrent.effectiveCliPermissions).toEqual(saved.effectiveCliPermissions);
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 180_000);
}
