import { expect, test } from 'bun:test';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { parseExecutorScriptPolicySnapshot } from '../../../contract/script-permission-parsing.js';
import { CLI_PERMISSION_KEYS } from '../../../contract/script-permissions.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { inspectCliContext } from '../../support/ipc-cli-probe.js';
import { SpaDriver } from '../../support/spa-driver.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

test('executor editor grants and revokes workspace CLI access without replacing the worker', async () => {
  await withE2eFixture('execution-cli-grant', async (fixture) => {
    const executorId = fixture.integration.client.executorId;
    const snapshot = async () => (await fixture.integration.client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors'))
      .executors.find((executor) => executor.id === executorId)!;
    const before = await snapshot();
    const discover = () => inspectCliContext(fixture.integration, 'executor');
    expect(await throwingRejectionOf(discover())).toThrow('HTTP 403');
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await app.clickButton('More actions');
    await app.waitForMenuItemEnabled('Settings');
    await app.clickMenuItem('Settings');
    await app.waitForButton('Executors');
    await app.clickButton('Executors');
    const policyRoute = `/api/v1/script-permissions/executors/${executorId}`;
    const modeSelector = '[data-permission-dialog] select';
    const managementSelector = '[data-permission-dialog] button[role="switch"][id$="-management"]';
    const assertPolicy = async (mode: 'off' | 'full', allowExecutorManagement: boolean) => {
      const saved = parseExecutorScriptPolicySnapshot(await fixture.integration.client.get<unknown>(policyRoute));
      expect(saved).toMatchObject({
        executorId, cliPermissions: { mode }, scriptLimits: { allowWorkspaceReads: false }, allowExecutorManagement,
        effectiveCliPermissions: {
          scope: mode === 'full' ? 'all-executors' : 'this-executor',
          allowsManagement: mode === 'full' && allowExecutorManagement,
          rules: Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, mode === 'full' ? 'allow' : 'deny'])),
        },
      });
    };
    const openPolicy = async () => {
      const label = 'CLI permissions: Integration worker';
      await app.waitForButtonEnabled(label);
      await app.clickButton(label);
      await fixture.page.waitForSelector(modeSelector);
    };
    const changeMode = async (value: 'full' | 'off') => {
      await fixture.page.$eval(modeSelector, (element, value) => {
        (element as HTMLSelectElement).value = value;
        element.dispatchEvent(new Event('change', { bubbles: true }));
      }, value);
      await fixture.page.waitForFunction(
        (selector, disabled) => document.querySelector<HTMLButtonElement>(selector)?.disabled === disabled,
        { timeout: 10_000 }, managementSelector, value === 'off',
      );
    };
    const save = async () => {
      const saved = fixture.page.waitForResponse((response) => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === policyRoute);
      await app.clickButton('Save', { last: true });
      expect((await saved).status()).toBe(200);
      await fixture.page.waitForSelector('[data-permission-dialog]', { hidden: true });
      expect(await snapshot()).toMatchObject({ instanceId: before.instanceId, availability: 'ready' });
    };

    await assertPolicy('off', false);
    await openPolicy();
    expect(await fixture.page.$eval(modeSelector, (element) => (element as HTMLSelectElement).value)).toBe('off');
    await app.waitForText("CLI access applies to the worker's OS account");
    await changeMode('full');
    await save();
    await assertPolicy('full', false);
    expect(await discover()).toMatchObject({ target: executorId });

    await openPolicy();
    await fixture.page.$eval(managementSelector, (control) => (control as HTMLButtonElement).click());
    await fixture.page.waitForSelector(`${managementSelector}[aria-checked="true"]`, { timeout: 10_000 });
    await save();
    await assertPolicy('full', true);

    await openPolicy();
    await changeMode('off');
    await save();
    await assertPolicy('off', true);
    expect(await throwingRejectionOf(discover())).toThrow('HTTP 403');
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-executor-dials', projectRoots: 'separate' });
}, 60_000);
