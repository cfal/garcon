import { describe, expect, test } from 'bun:test';
import type { Page } from 'puppeteer-core';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

async function openRemoteSettings(app: SpaDriver): Promise<void> {
  await app.clickButton('More actions');
  await app.waitForMenuItemEnabled('Settings');
  await app.clickMenuItem('Settings');
  await app.waitForButton('Permissions');
  await app.clickButton('Permissions');
}

async function setSwitch(
  page: Page,
  selector: string,
  enabled: boolean,
): Promise<void> {
  await page.waitForFunction(
    ({ selector, enabled }) => {
      const control = document.querySelector<HTMLButtonElement>(selector);
      return control?.getAttribute('aria-checked') === String(!enabled) && !control.disabled;
    },
    { timeout: 20_000 },
    { selector, enabled },
  );
  await page.$eval(selector, (element) => (element as HTMLButtonElement).click());
  await page.waitForFunction(
    ({ selector, enabled }) => {
      const control = document.querySelector<HTMLButtonElement>(selector);
      return control?.getAttribute('aria-checked') === String(enabled) && !control.disabled;
    },
    { timeout: 20_000 },
    { selector, enabled },
  );
}

describe('Lightpanda agent command settings', () => {
  test('persists command settings through a hidden parent and reload', async () => {
    await withE2eFixture('agent-command-settings', async (fixture) => {
      const app = new SpaDriver(fixture.page, fixture.integration);
      await app.open();
      await fixture.waitForSpaWebSocket();
      await openRemoteSettings(app);

      await fixture.page.waitForFunction(
        () => {
          const parent = document.querySelector<HTMLButtonElement>('[data-permission-master]');
          const discovery = document.querySelector<HTMLButtonElement>(
            'button[id$="-chatIdDiscovery"]',
          );
          const send = document.querySelector<HTMLButtonElement>('button[id$="-sendMessage"]');
          return parent?.getAttribute('aria-checked') === 'true'
            && discovery?.getAttribute('aria-checked') === 'true'
            && send?.getAttribute('aria-checked') === 'true';
        },
        { timeout: 20_000 },
      );

      await setSwitch(fixture.page, 'button[id$="-sendMessage"]', false);
      await setSwitch(fixture.page, 'button[id$="-startAgent"]', false);
      await setSwitch(fixture.page, 'button[id$="-resumeAgent"]', false);
      await setSwitch(fixture.page, 'button[id$="-schedule"]', false);
      await setSwitch(fixture.page, '[data-permission-master]', false);
      await fixture.page.waitForFunction(
        () => document.querySelector('button[id$="-sendMessage"]') === null,
        { timeout: 20_000 },
      );

      const beforeReloadConnections = await fixture.spaWebSocketConnectionCount();
      await fixture.page.reload({ waitUntil: [] });
      await fixture.waitForSpaWebSocket({ afterConnectionCount: beforeReloadConnections });
      await openRemoteSettings(app);
      await fixture.page.waitForFunction(
        () => {
          const parent = document.querySelector<HTMLButtonElement>('[data-permission-master]');
          return parent?.getAttribute('aria-checked') === 'false'
            && document.querySelector('button[id$="-sendMessage"]') === null;
        },
        { timeout: 20_000 },
      );

      await setSwitch(fixture.page, '[data-permission-master]', true);
      await fixture.page.waitForFunction(
        () => {
          const discovery = document.querySelector<HTMLButtonElement>(
            'button[id$="-chatIdDiscovery"]',
          );
          const send = document.querySelector<HTMLButtonElement>('button[id$="-sendMessage"]');
          return discovery?.getAttribute('aria-checked') === 'true'
            && send?.getAttribute('aria-checked') === 'false';
        },
        { timeout: 20_000 },
      );

      const settings = await fixture.integration.client.get<RemoteSettingsSnapshot>(
        '/api/v1/app/settings',
      );
      expect(settings.features.agentCommands).toEqual({
        enabled: true,
        chatIdDiscovery: true,
        sendMessage: false,
        startAgent: false,
        resumeAgent: false,
        schedule: false,
        tickets: true,
      });
      fixture.assertNoBrowserErrors();
    });
  });
});
