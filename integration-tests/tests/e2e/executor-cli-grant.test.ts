import { expect, test } from 'bun:test';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { parseExecutorScriptPolicySnapshot } from '../../../contract/script-permission-parsing.js';
import { CLI_PERMISSION_KEYS } from '../../../contract/script-permissions.js';
import { runCli } from '../../support/cli-fixture.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { inspectCliContext } from '../../support/ipc-cli-probe.js';
import { SpaDriver } from '../../support/spa-driver.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

const WORKER_LABEL = 'Integration worker';
const READ_ONLY_RULES = Object.fromEntries(
  CLI_PERMISSION_KEYS.map((key) => [
    key,
    ['chat_metadata', 'transcripts', 'read_tickets', 'read_schedules'].includes(key) ? 'allow' : 'deny',
  ]),
);
const CUSTOM_RULES = { ...READ_ONLY_RULES, execution: 'allow' };

test('executor permissions grant, narrow and revoke workspace CLI access without replacing the worker', async () => {
  await withE2eFixture('execution-cli-grant', async (fixture) => {
    const { client } = fixture.integration;
    const executorId = client.executorId;
    const policyRoute = `/api/v1/script-permissions/executors/${executorId}`;
    const page = fixture.page;
    const snapshot = async () => (await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors'))
      .executors.find((executor) => executor.id === executorId)!;
    const savedPolicy = async () => {
      const parsed = parseExecutorScriptPolicySnapshot(await client.get<unknown>(policyRoute));
      if (!parsed) throw new Error('Missing executor script policy snapshot');
      return parsed;
    };
    const discover = () => inspectCliContext(fixture.integration, 'executor');
    const providers = () => runCli(fixture.integration, ['executor', 'providers', '--json'], 'executor');
    const expectProvidersDenied = async (reason: 'off' | 'management') => {
      const denied = await providers();
      expect(denied).toMatchObject({ exitCode: 3, stdout: '' });
      expect(denied.stderr).toContain(reason === 'off' ? 'HTTP 403' : 'CLI_ACCESS_DENIED');
    };
    const before = await snapshot();
    expect(await throwingRejectionOf(discover())).toThrow('HTTP 403');
    await expectProvidersDenied('off');
    const app = new SpaDriver(page, fixture.integration);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await app.clickButton('More actions');
    await app.waitForMenuItemEnabled('Settings');
    await app.clickMenuItem('Settings');
    await app.waitForButton('Executors');
    await app.clickButton('Executors');
    const permissionsLink = `a[aria-label="Permissions for ${WORKER_LABEL}"]`;
    await page.waitForSelector(permissionsLink, { timeout: 10_000 });
    await page.$eval(permissionsLink, (element) => (element as HTMLElement).click());
    const rowSelector = `[data-permission-executor="${executorId}"]`;
    const modeSelector = `${rowSelector} select[aria-label="CLI access for ${WORKER_LABEL}"]`;
    const scopeSelector = `${rowSelector} select:not([aria-label])`;
    const readsSelector = `${rowSelector} button[role="switch"][aria-label="Script workspace reads for ${WORKER_LABEL}"]`;
    const managementSelector = `${rowSelector} button[role="switch"][aria-label="Allow executor management for ${WORKER_LABEL}"]`;
    await page.waitForSelector(rowSelector, { timeout: 10_000 });
    await page.waitForFunction(
      (selector) => document.activeElement?.matches(selector) === true,
      { timeout: 10_000 }, rowSelector,
    );
    const clickRowButton = async (text: string) => {
      await page.waitForFunction(
        (selector, expected) => [...document.querySelectorAll<HTMLButtonElement>(`${selector} button`)].some(
          (button) => button.textContent?.trim() === expected && !button.disabled,
        ),
        { timeout: 10_000 }, rowSelector, text,
      );
      await page.$eval(rowSelector, (row, expected) => {
        const button = [...row.querySelectorAll<HTMLButtonElement>('button')].find(
          (candidate) => candidate.textContent?.trim() === expected,
        );
        if (!button) throw new Error(`Missing button: ${expected}`);
        button.click();
      }, text);
    };
    const changeMode = async (value: 'off' | 'full' | 'custom') => {
      await page.$eval(modeSelector, (element, next) => {
        const select = element as HTMLSelectElement;
        select.value = next;
        select.dispatchEvent(new Event('change', { bubbles: true }));
      }, value);
      await page.waitForFunction(
        (selector, expected) => (document.querySelector<HTMLSelectElement>(selector)?.value ?? '') === expected,
        { timeout: 10_000 }, modeSelector, value,
      );
    };
    const managementDisabled = () => page.$eval(managementSelector, (control) => (control as HTMLButtonElement).disabled);
    const save = async (review: boolean, beforeConfirm?: () => Promise<void>) => {
      const saved = page.waitForResponse((response) => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === policyRoute);
      await clickRowButton(`Save ${WORKER_LABEL}`);
      if (review) {
        await page.waitForFunction(
          (expected) => document.activeElement?.textContent?.trim() === expected,
          { timeout: 10_000 }, 'Save and widen access',
        );
        await beforeConfirm?.();
        await clickRowButton('Save and widen access');
      }
      expect((await saved).status()).toBe(200);
      await page.waitForFunction(
        (selector, text) => ![...document.querySelectorAll<HTMLButtonElement>(`${selector} button`)]
          .some((button) => button.textContent?.trim() === text),
        { timeout: 10_000 }, rowSelector, `Save ${WORKER_LABEL}`,
      );
    };

    expect(await page.$eval(readsSelector, (control) => control.getAttribute('aria-checked'))).toBe('false');
    expect(await page.$eval(modeSelector, (element) => (element as HTMLSelectElement).value)).toBe('off');
    expect(await managementDisabled()).toBe(true);
    expect((await savedPolicy()).cliPermissions).toEqual({ mode: 'off' });

    await changeMode('full');
    expect(await managementDisabled()).toBe(false);
    await save(true, async () => {
      expect((await savedPolicy()).cliPermissions).toEqual({ mode: 'off' });
    });
    expect(await savedPolicy()).toMatchObject({
      executorId,
      cliPermissions: { mode: 'full' },
      scriptLimits: { allowWorkspaceReads: false },
      allowExecutorManagement: false,
      effectiveCliPermissions: {
        scope: 'all-executors',
        allowsManagement: false,
        rules: Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'allow'])),
      },
    });
    expect(await discover()).toMatchObject({ target: executorId });
    await expectProvidersDenied('management');

    await page.$eval(managementSelector, (control) => (control as HTMLButtonElement).click());
    await page.waitForSelector(`${managementSelector}[aria-checked="true"]`, { timeout: 10_000 });
    await save(true, async () => {
      expect((await savedPolicy()).allowExecutorManagement).toBe(false);
    });
    expect(await savedPolicy()).toMatchObject({
      cliPermissions: { mode: 'full' },
      allowExecutorManagement: true,
      effectiveCliPermissions: { scope: 'all-executors', allowsManagement: true },
    });
    const allowedProviders = await providers();
    expect(allowedProviders, allowedProviders.stderr).toMatchObject({ exitCode: 0, stderr: '' });
    const listedProviders = JSON.parse(allowedProviders.stdout) as { providers: { id: string }[] };
    expect(listedProviders.providers.some(({ id }) => id === fixture.integration.directAgents.openAi.provider.providerId)).toBe(true);

    await changeMode('custom');
    await page.waitForSelector(scopeSelector, { timeout: 10_000 });
    expect(await page.$eval(scopeSelector, (element) => (element as HTMLSelectElement).value)).toBe('this-executor');
    await page.$eval(rowSelector, (row) => {
      for (const details of row.querySelectorAll('details')) (details as HTMLDetailsElement).open = true;
    });
    const executionSelector = `${rowSelector} fieldset[data-rule="execution"] input[type="radio"]`;
    const executionRadios = await page.$$eval(
      executionSelector,
      (inputs) => inputs.map((input) => ({
        value: (input as HTMLInputElement).value,
        label: input.closest('label')?.textContent?.trim() ?? '',
        checked: (input as HTMLInputElement).checked,
      })),
    );
    expect(executionRadios.map(({ value }) => value)).toEqual(['global', 'allow', 'deny']);
    expect(executionRadios[0]?.label).toMatch(/^Global \(/);
    expect(executionRadios[1]?.label).toBe('Allow');
    expect(executionRadios[2]?.label).toBe('Deny');
    expect(executionRadios.some(({ label }) => label === 'Ask')).toBe(false);
    const clickExecution = async (value: 'allow' | 'deny') => {
      await page.$$eval(executionSelector, (inputs, expected) => {
        const input = (inputs as HTMLInputElement[]).find((radio) => radio.value === expected);
        if (!input) throw new Error(`Missing execution radio for ${expected}`);
        input.click();
      }, value);
    };
    const waitForExecution = async (value: 'allow' | 'deny') => {
      await page.waitForFunction(
        (selector, expected) => Array.from(document.querySelectorAll<HTMLInputElement>(selector))
          .find((radio) => radio.value === expected)?.checked === true,
        { timeout: 10_000 }, executionSelector, value,
      );
    };
    await clickExecution('allow');
    await waitForExecution('allow');
    await clickRowButton('Use read-only rules');
    await waitForExecution('deny');
    await clickExecution('allow');
    await waitForExecution('allow');
    await save(false);
    expect(await savedPolicy()).toMatchObject({
      executorId,
      scriptLimits: { allowWorkspaceReads: false },
      allowExecutorManagement: true,
      cliPermissions: { mode: 'custom', scope: 'this-executor', rules: CUSTOM_RULES },
      effectiveCliPermissions: {
        scope: 'this-executor',
        allowsManagement: true,
        rules: CUSTOM_RULES,
      },
    });
    expect(await discover()).toMatchObject({ target: executorId });

    await changeMode('off');
    expect(await managementDisabled()).toBe(true);
    expect(await page.$eval(managementSelector, (control) => control.getAttribute('aria-checked'))).toBe('true');
    await save(false);
    expect(await savedPolicy()).toMatchObject({
      executorId,
      cliPermissions: { mode: 'off' },
      scriptLimits: { allowWorkspaceReads: false },
      allowExecutorManagement: true,
      effectiveCliPermissions: {
        scope: 'this-executor',
        allowsManagement: false,
        rules: Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'deny'])),
      },
    });
    expect(await throwingRejectionOf(discover())).toThrow('HTTP 403');
    await expectProvidersDenied('off');
    expect(await snapshot()).toMatchObject({ instanceId: before.instanceId, availability: 'ready' });
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-executor-dials', projectRoots: 'separate' });
}, 120_000);
