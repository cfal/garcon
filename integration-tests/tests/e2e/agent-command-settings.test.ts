import { expect, test } from 'bun:test';
import { scriptPreset, type WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

test('Local command permissions persist through reload independently of new executor defaults', async () => {
  await withE2eFixture('agent-command-settings', async fixture => {
    const { page, integration } = fixture;
    const app = new SpaDriver(page, integration);
    const path = '/api/v1/script-permissions/workspace';
    const policy = () => integration.client.get<WorkspaceScriptPolicySnapshot>(path);
    const before = await policy();
    await app.open();
    await fixture.waitForSpaWebSocket();
    const open = async () => {
      await app.clickButton('More actions');
      await app.waitForMenuItemEnabled('Settings');
      await app.clickMenuItem('Settings');
      await app.waitForButton('Executors');
      await app.clickButton('Executors');
      const selector = 'button[aria-label="Permissions for Local"]';
      await page.waitForSelector(selector);
      await page.$eval(selector, button => (button as HTMLElement).click());
      await page.waitForSelector('input[name="script"]');
    };
    const preset = () => page.$eval('input[name="script"]', input => input.closest('section')!.querySelector('select')!.value);
    await open();
    expect(await preset()).toBe('privileged');
    const saved = page.waitForResponse(response => response.request().method() === 'PUT' && new URL(response.url()).pathname === path);
    await page.$eval('input[name="script"]', input => {
      const select = input.closest('section')!.querySelector('select')!;
      select.value = 'off';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await page.$eval('input[name="script"]', input => document.querySelector<HTMLButtonElement>(`button[form="${input.closest('form')!.id}"]`)!.click());
    expect((await saved).status()).toBe(200);
    const count = await fixture.spaWebSocketConnectionCount();
    await page.reload({ waitUntil: [] });
    await fixture.waitForSpaWebSocket({ afterConnectionCount: count });
    await open();
    expect(await preset()).toBe('off');
    expect(await policy()).toMatchObject({
      localScript: { rules: scriptPreset('off') }, initialScript: before.initialScript, initialCli: before.initialCli,
    });
    fixture.assertNoBrowserErrors();
  });
});
