import { describe, expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ShareChatResponse } from '../../../contract/share-types.js';
import {
  type E2eFixture,
  withE2eFixture,
} from '../../support/e2e-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

async function clickPreambleRowAction(
  fixture: E2eFixture,
  title: string,
  action: string,
): Promise<void> {
  await fixture.page.waitForFunction(({ title, action }) => {
    const row = [...document.querySelectorAll<HTMLElement>('[data-slot="preamble-row"]')]
      .find((element) => element
        .querySelector('[data-slot="preamble-row-title"]')?.textContent?.trim() === title);
    const button = [...(row?.querySelectorAll<HTMLButtonElement>('button') ?? [])]
      .find((element) => element.getAttribute('aria-label') === action);
    return Boolean(button && !button.disabled);
  }, { timeout: 20_000 }, { title, action });
  await fixture.page.evaluate(({ title, action }) => {
    const row = [...document.querySelectorAll<HTMLElement>('[data-slot="preamble-row"]')]
      .find((element) => element
        .querySelector('[data-slot="preamble-row-title"]')?.textContent?.trim() === title);
    const button = [...(row?.querySelectorAll<HTMLButtonElement>('button') ?? [])]
      .find((element) => element.getAttribute('aria-label') === action);
    if (!button) throw new Error(`Missing ${action} action for ${title}.`);
    button.click();
  }, { title, action });
}

async function exposeLightpandaTranscript(fixture: E2eFixture): Promise<void> {
  await fixture.page.waitForFunction(
    () => document.querySelector('[data-chat-scroll-viewport]')?.getAttribute('aria-busy')
      === 'false',
    { timeout: 20_000 },
  );
  await fixture.page.$eval('[data-chat-scroll-viewport]', (element) => {
    Object.defineProperty(element, 'clientHeight', {
      configurable: true,
      get: () => 720,
    });
    element.dispatchEvent(new Event('scroll', { bubbles: true }));
  });
  await fixture.page.waitForFunction(
    () => [...document.querySelectorAll<HTMLElement>(
      '[data-chat-message-type="transcript-notice"]',
    )].some((element) => element.textContent?.includes('Preambles applied')),
    { timeout: 20_000 },
  );
}

async function selectDirectory(
  fixture: E2eFixture,
  name: string,
  expectedPath: string,
): Promise<void> {
  await fixture.page.waitForFunction(
    (expectedName) => {
      const dialog = document.querySelector<HTMLElement>('[role="dialog"][aria-label="Select Directory"]');
      return [...(dialog?.querySelectorAll<HTMLButtonElement>('button') ?? [])]
        .some((button) => button.textContent?.trim() === expectedName);
    },
    { timeout: 20_000 },
    name,
  );
  await fixture.page.evaluate((expectedName) => {
    const dialog = document.querySelector<HTMLElement>('[role="dialog"][aria-label="Select Directory"]');
    const button = [...(dialog?.querySelectorAll<HTMLButtonElement>('button') ?? [])]
      .find((candidate) => candidate.textContent?.trim() === expectedName);
    if (!button) throw new Error(`Missing directory picker entry: ${expectedName}`);
    button.click();
  }, name);
  await fixture.page.waitForFunction(
    (path) => [...document.querySelectorAll<HTMLInputElement>('input[aria-label="Project path"]')]
      .some((input) => input.value === path),
    { timeout: 20_000 },
    expectedPath,
  );
  await fixture.page.evaluate(() => {
    const dismiss = document.querySelector<HTMLButtonElement>(
      '[data-slot="directory-browser-dismiss"]',
    );
    if (!dismiss) throw new Error('Missing directory picker dismiss control.');
    dismiss.click();
  });
  await fixture.page.waitForFunction(
    () => document.querySelector('[role="dialog"][aria-label="Select Directory"]') === null,
    { timeout: 20_000 },
  );
}

describe('Lightpanda preambles', () => {
  test('[TLV5-PREAMBLE.06-LIGHTPANDA-01] manages the catalog and renders an application notice', async () => {
    await withE2eFixture('preambles', async (fixture) => {
      const app = new SpaDriver(fixture.page, fixture.integration);
      const primaryProjectPath = join(fixture.integration.dirs.project, 'primary');
      const secondaryProjectPath = join(fixture.integration.dirs.project, 'secondary');
      await Promise.all([
        mkdir(primaryProjectPath, { recursive: true }),
        mkdir(secondaryProjectPath, { recursive: true }),
      ]);
      await fixture.page.setViewport({ width: 1_280, height: 2_000 });
      await app.open();
      await fixture.waitForSpaWebSocket();
      const bundledPreambleIds = new Set(
        (await fixture.integration.client.get<PreamblesSnapshot>('/api/v1/preambles'))
          .preambles.map((preamble) => preamble.id),
      );

      await app.clickButton('More actions');
      await app.waitForMenuItemEnabled('Preambles');
      await app.clickMenuItem('Preambles');
      await app.waitForButtonEnabled('Add preamble');

      await app.clickButton('Add preamble');
      await app.fill('#preamble-title', 'Global UI rules');
      await app.fill(
        'textarea[placeholder="Write preamble instructions..."]',
        'SYNTHETIC_GLOBAL_UI_BODY',
      );
      await app.waitForButton('Save Preamble');
      await app.clickButton('Save Preamble');
      await app.waitForText('Global UI rules');

      await clickPreambleRowAction(
        fixture,
        'Global UI rules',
        'Exclude Global UI rules from defaults',
      );
      await fixture.page.waitForFunction(
        () => [...document.querySelectorAll<HTMLElement>('[data-slot="preamble-row"]')]
          .some((element) => element.querySelector('[data-slot="preamble-row-title"]')
            ?.textContent?.trim() === 'Global UI rules' && element.textContent?.includes('Manual only')),
        { timeout: 20_000 },
      );
      await fixture.page.evaluate(() => {
        const originalFetch = globalThis.fetch.bind(globalThis);
        const released = new Promise<void>((resolve) => {
          document.addEventListener('release-preamble-save', () => resolve(), { once: true });
        });
        const gatedFetch = async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = input instanceof Request ? input.url : String(input);
          const response = await originalFetch(input, init);
          if (new URL(url, location.href).pathname === '/api/v1/preambles' && init?.method === 'PUT') {
            document.documentElement.dataset.preambleSavePending = 'true';
            await released;
          }
          return response;
        };
        Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true, value: gatedFetch });
      });
      await clickPreambleRowAction(
        fixture,
        'Global UI rules',
        'Include Global UI rules by default',
      );
      await fixture.page.waitForFunction(
        () => [...document.querySelectorAll<HTMLElement>('[data-slot="preamble-row"]')]
          .some((element) => element.querySelector('[data-slot="preamble-row-title"]')
            ?.textContent?.trim() === 'Global UI rules' && !element.textContent?.includes('Manual only')),
        { timeout: 20_000 },
      );
      await fixture.page.waitForFunction(() => document.documentElement.dataset.preambleSavePending === 'true');
      expect(await fixture.page.evaluate(() => [...document.querySelectorAll<HTMLButtonElement>('button')]
        .find((button) => button.textContent?.trim() === 'Add preamble')?.disabled)).toBe(true);
      await fixture.page.evaluate(() => document.dispatchEvent(new Event('release-preamble-save')));
      await app.waitForButtonEnabled('Add preamble');
      await app.clickButton('Add preamble');
      await app.fill('#preamble-title', 'Project UI rules');
      await app.fill(
        'textarea[placeholder="Write preamble instructions..."]',
        'SYNTHETIC_PROJECT_UI_BODY',
      );
      await fixture.page.$$eval(
        'input[type="radio"][name="preamble-scope"]',
        (elements) => (elements[1] as HTMLInputElement | undefined)?.click(),
      );
      await app.clickButton('Add project path');
      await selectDirectory(fixture, 'primary', primaryProjectPath);
      await fixture.page.evaluate(() => {
        const label = [...document.querySelectorAll<HTMLLabelElement>('label')]
          .find((element) => element.textContent?.includes('Apply to nested paths'));
        const checkbox = label?.querySelector<HTMLInputElement>('input[type="checkbox"]');
        if (!checkbox) throw new Error('Missing nested-path checkbox.');
        checkbox.click();
      });
      await app.clickButton('Add project path');
      await selectDirectory(fixture, 'secondary', secondaryProjectPath);
      await app.waitForButton('Save Preamble');
      await app.clickButton('Save Preamble');
      await app.waitForText('Project UI rules');

      const scopedCatalog = await fixture.integration.client.get<PreamblesSnapshot>(
        '/api/v1/preambles',
      );
      const scoped = scopedCatalog.preambles.find((preamble) => preamble.title === 'Project UI rules');
      expect(scoped?.enabled).toBe(true);
      expect(scoped?.scope).toEqual({
        type: 'project-paths',
        rules: [
          { projectPath: primaryProjectPath, includeNested: true },
          { projectPath: secondaryProjectPath, includeNested: false },
        ],
      });

      await app.fill(
        'input[placeholder="Filter by title, text, or project path"]',
        fixture.integration.dirs.project,
      );
      await app.waitForText('Project UI rules');
      expect(await app.exactTextCount('Global UI rules')).toBe(0);
      expect(await fixture.page.$eval(
        '[data-slot="preamble-row"] button[aria-label="Move Project UI rules up"]',
        (element) => (element as HTMLButtonElement).disabled,
      )).toBeTrue();
      await app.clickButton('Clear preamble filter');
      await app.waitForText('Global UI rules');

      // The catalog renders the optimistic order before new chats can use it.
      const [reordered] = await Promise.all([
        fixture.page.waitForResponse((response) => response.request().method() === 'PUT'
          && new URL(response.url()).pathname === '/api/v1/preambles/reorder', { timeout: 20_000 }),
        clickPreambleRowAction(fixture, 'Project UI rules', 'Move Project UI rules up'),
      ]);
      expect(reordered.status()).toBe(200);
      await fixture.page.waitForFunction(
        () => [...document.querySelectorAll<HTMLElement>('[data-slot="preamble-row-title"]')]
          .map((element) => element.textContent?.trim())
          .filter((title) => title === 'Project UI rules' || title === 'Global UI rules')
          .join('|') === 'Project UI rules|Global UI rules',
        { timeout: 20_000 },
      );

      await app.clickButton('Close');
      const held = fixture.integration.fakeProviders.openAi.holdNext({
        model: fixture.integration.directAgents.openAi.provider.model,
      });
      const providerRequest = await app.startOpenAiDirectChat('visible UI boundary prompt', {
        projectPath: primaryProjectPath,
        requestMatcher: { model: fixture.integration.directAgents.openAi.provider.model },
      });
      expect(providerRequest.lastUserText).toContain('SYNTHETIC_PROJECT_UI_BODY');
      expect(providerRequest.lastUserText).toContain('SYNTHETIC_GLOBAL_UI_BODY');
      expect(providerRequest.lastUserText).toEndWith('visible UI boundary prompt');
      expect(held.releaseText('visible UI response')).toBeTrue();
      await app.waitForAssistantMessageContaining('visible UI response');
      await app.waitForChatProcessing(false);
      await exposeLightpandaTranscript(fixture);

      expect(await fixture.page.evaluate(() => {
        const rows = [...document.querySelectorAll<HTMLElement>('[data-chat-message-type]')];
        const noticeIndex = rows.findIndex((element) =>
          element.dataset.chatMessageType === 'transcript-notice'
          && element.textContent?.includes('Preambles applied'));
        const userIndex = rows.findIndex((element) =>
          element.dataset.chatMessageType === 'user-message'
          && element.textContent?.trim() === 'visible UI boundary prompt');
        const notice = rows[noticeIndex];
        return {
          adjacent: noticeIndex >= 0 && userIndex === noticeIndex + 1,
          titles: notice
            ? [...notice.querySelectorAll(
              '[data-slot="preamble-application-label"], [data-slot="preamble-application-title"]',
            )].map((element) => element.textContent?.trim())
            : [],
        };
      })).toEqual({
        adjacent: true,
        titles: ['Preambles applied', 'Project UI rules', 'Global UI rules'],
      });

      await app.clickButton('More actions');
      await app.waitForMenuItemEnabled('Preambles');
      await app.clickMenuItem('Preambles');
      await app.waitForText('Global UI rules');
      await clickPreambleRowAction(fixture, 'Global UI rules', 'Edit Global UI rules');
      await app.fill('#preamble-title', 'Global UI rules renamed');
      await app.clickButton('Save Preamble');
      await app.waitForText('Global UI rules renamed');

      await clickPreambleRowAction(fixture, 'Project UI rules', 'Remove Project UI rules');
      await app.waitForButton('Remove preamble');
      await app.clickButton('Remove preamble', { last: true });
      await fixture.page.waitForFunction(
        () => ![...document.querySelectorAll<HTMLElement>('[data-slot="preamble-row"]')]
          .some((element) => element
            .querySelector('[data-slot="preamble-row-title"]')?.textContent?.trim()
            === 'Project UI rules'),
        { timeout: 20_000 },
      );

      const catalog = await fixture.integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const customPreambles = catalog.preambles.filter(
        (preamble) => !bundledPreambleIds.has(preamble.id),
      );
      expect(customPreambles.map((preamble) => preamble.title)).toEqual([
        'Global UI rules renamed',
      ]);
      expect(customPreambles[0]?.enabled).toBe(true);
      await app.clickButton('Close');

      const beforeReloadConnections = await fixture.spaWebSocketConnectionCount();
      await fixture.page.reload({ waitUntil: [] });
      await fixture.waitForSpaWebSocket({ afterConnectionCount: beforeReloadConnections });
      await exposeLightpandaTranscript(fixture);
      expect(await fixture.page.evaluate(() => {
        const notice = [...document.querySelectorAll<HTMLElement>(
          '[data-chat-message-type="transcript-notice"]',
        )].find((element) => element.textContent?.includes('Preambles applied'));
        return notice?.innerText ?? '';
      })).toContain('Project UI rules');
      expect(await fixture.page.evaluate(() => {
        const notice = [...document.querySelectorAll<HTMLElement>(
          '[data-chat-message-type="transcript-notice"]',
        )].find((element) => element.textContent?.includes('Preambles applied'));
        return notice?.innerText ?? '';
      })).toContain('Global UI rules');
      expect(await fixture.page.evaluate(() => {
        const notice = [...document.querySelectorAll<HTMLElement>(
          '[data-chat-message-type="transcript-notice"]',
        )].find((element) => element.textContent?.includes('Preambles applied'));
        return notice?.innerText ?? '';
      })).not.toContain('Global UI rules renamed');

      const chatId = await fixture.page.evaluate(() =>
        decodeURIComponent(globalThis.location.pathname.slice('/chat/'.length)),
      );
      const share = await fixture.integration.client.post<ShareChatResponse>(
        '/api/v1/chats/share',
        { chatId },
      );
      await fixture.page.goto(`${fixture.integration.garcon.baseUrl}${share.shareUrl}`, {
        waitUntil: [],
      });
      await app.waitForText('Preambles applied');
      await app.waitForText('Project UI rules');
      await app.waitForText('Global UI rules');
      expect(await fixture.page.evaluate(() => {
        const rows = [...document.querySelectorAll<HTMLElement>('main .chat-message')];
        const noticeIndex = rows.findIndex((element) =>
          element.textContent?.includes('Preambles applied'));
        const userIndex = rows.findIndex((element) =>
          element.textContent?.trim() === 'visible UI boundary prompt');
        return noticeIndex >= 0 && userIndex === noticeIndex + 1;
      })).toBeTrue();
      expect(await fixture.page.evaluate(() =>
        document.body.innerText.includes('SYNTHETIC_GLOBAL_UI_BODY'))).toBeFalse();
      expect(await fixture.page.evaluate(() =>
        document.body.innerText.includes('SYNTHETIC_PROJECT_UI_BODY'))).toBeFalse();
      fixture.assertNoBrowserErrors();
    });
  }, 60_000);
});
