import { expect, test } from 'bun:test';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import { parseExecutorScriptPolicySnapshot } from '../../../contract/script-permission-parsing.js';
import { CLI_PERMISSION_KEYS, cliPreset } from '../../../contract/script-permissions.js';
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
    await app.dismissEmptyWorkspaceLanding();
    await fixture.waitForSpaWebSocket();
    await app.clickButton('More actions');
    await app.waitForMenuItemEnabled('Settings');
    await app.clickMenuItem('Settings');
    await app.waitForButton('Executors');
    await app.clickButton('Executors');
    const permissionsLink = `button[aria-label="Permissions for ${WORKER_LABEL}"]`;
    const open = async () => {
      await page.waitForSelector(permissionsLink);
      await page.$eval(permissionsLink, button => (button as HTMLElement).click());
      await page.waitForSelector('input[name="cli"]');
    };
    const change = async (name: string, value: string) => {
      await page.evaluate((title, next) => {
        const section = document.querySelector('input[name="cli"]')?.closest('section');
        const label = [...section?.querySelectorAll('label') ?? []].find(item => item.textContent?.trim().startsWith(title));
        const select = label?.querySelector('select');
        if (!select) throw new Error(`Missing CLI action ${title}`);
        select.value = next;
        select.dispatchEvent(new Event('change', { bubbles: true }));
      }, name, value);
    };
    const toggleManagement = () => page.$eval('input[name="cli"]', input => {
      input.closest('form')!.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    });
    const initial = await savedPolicy();
    const save = async () => {
      const saved = page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === policyRoute);
      await page.$eval('input[name="cli"]', input => {
        document.querySelector<HTMLButtonElement>(`button[form="${input.closest('form')!.id}"]`)!.click();
      });
      expect((await saved).status()).toBe(200);
      await page.waitForSelector(permissionsLink);
      expect((await savedPolicy()).script).toEqual(initial.script);
    };
    await open();
    await change('Preset', 'admin');
    await page.$$eval('input[name="cli"]', controls => (controls[2] as HTMLInputElement).click());
    expect(await savedPolicy()).toEqual(initial);
    await save();
    expect((await savedPolicy()).effectiveCliPermissions).toEqual({
      scope: 'all-executors', allowsManagement: false,
      rules: { ...cliPreset('admin'), workspace_read: 'allow' },
    });
    expect(await discover()).toMatchObject({ target: executorId });
    await expectProvidersDenied('management');
    await open();
    await toggleManagement();
    expect((await savedPolicy()).allowExecutorManagement).toBe(false);
    await save();
    expect((await savedPolicy()).effectiveCliPermissions.allowsManagement).toBe(true);
    const allowedProviders = await providers();
    expect(allowedProviders, allowedProviders.stderr).toMatchObject({ exitCode: 0, stderr: '' });
    const listedProviders = JSON.parse(allowedProviders.stdout) as { providers: { id: string }[] };
    expect(listedProviders.providers.some(({ id }) => id === fixture.integration.directAgents.openAi.provider.providerId)).toBe(true);

    await open();
    await change('Preset', 'read-only');
    await change('Start and resume', 'allow');
    await page.$$eval('input[name="cli"]', controls => (controls[0] as HTMLInputElement).click());
    await save();
    expect(await savedPolicy()).toMatchObject({
      executorId,
      allowExecutorManagement: true,
      cliPermissions: { mode: 'custom', scope: 'this-executor', rules: CUSTOM_RULES },
      effectiveCliPermissions: {
        scope: 'this-executor',
        allowsManagement: true,
        rules: CUSTOM_RULES,
      },
    });
    expect(await discover()).toMatchObject({ target: executorId });

    await open();
    await change('Preset', 'off');
    await app.waitForButtonEnabled('Remove grant');
    expect(await page.$eval('input[name="cli"]', input => {
      const management = input.closest('form')!.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
      return management.disabled && !management.checked;
    })).toBe(true);
    await app.clickButton('Remove grant');
    await save();
    expect(await savedPolicy()).toMatchObject({
      executorId,
      allowExecutorManagement: false,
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
