import { expect, test } from 'bun:test';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import type { ExecutorScriptPolicySnapshot } from '../../../contract/script-permissions.js';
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
    const policy = () => fixture.integration.client.get<ExecutorScriptPolicySnapshot>(policyRoute);
    const openPolicy = async () => {
      const label = 'CLI permissions: Integration worker';
      await app.waitForButtonEnabled(label);
      await app.clickButton(label);
      await fixture.page.waitForSelector('[data-permission-dialog] select');
    };
    const save = async () => {
      const saved = fixture.page.waitForResponse((response) => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === policyRoute);
      await app.clickButton('Save', { last: true });
      expect((await saved).status()).toBe(200);
      await fixture.page.waitForSelector('[data-permission-dialog]', { hidden: true });
      expect(await snapshot()).toMatchObject({ instanceId: before.instanceId, availability: 'ready' });
    };

    await openPolicy();
    const mode = '[data-permission-dialog] select';
    expect(await fixture.page.$eval(mode, (element) => (element as HTMLSelectElement).value)).toBe('off');
    await app.waitForText("CLI access applies to the worker's OS account");
    await fixture.page.select(mode, 'full');
    await save();
    expect(await policy()).toMatchObject({ cliPermissions: { mode: 'full' }, allowExecutorManagement: false });
    expect(await discover()).toMatchObject({ target: executorId });

    await openPolicy();
    await fixture.page.$eval('[data-permission-dialog] [role="switch"]', (control) => (control as HTMLButtonElement).click());
    await save();
    expect(await policy()).toMatchObject({ cliPermissions: { mode: 'full' }, allowExecutorManagement: true });

    await openPolicy();
    await fixture.page.select(mode, 'off');
    await save();
    expect(await policy()).toMatchObject({
      cliPermissions: { mode: 'off' },
      allowExecutorManagement: true,
      effectiveCliPermissions: { allowsManagement: false },
    });
    expect(await throwingRejectionOf(discover())).toThrow('HTTP 403');
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-executor-dials', projectRoots: 'separate' });
}, 60_000);
