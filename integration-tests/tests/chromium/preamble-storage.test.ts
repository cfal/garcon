import { expect, test } from 'bun:test';
import type { Locator, Page } from 'playwright';
import type { PreambleDataEntry, PreambleDataResponse, PreambleDataValue } from '../../../contract/preamble-data.js';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import { type ChromiumFixture, withChromiumFixture } from '../../support/chromium-fixture.js';

const script = `def hello():
    return "Hello"

preamble(name="Team", groups={"default": {"guidance": "Call hello().", "exports": [hello]}})
`;

const viewports = [
  { name: 'desktop', width: 1_440, height: 900, touch: false },
  { name: 'phone', width: 320, height: 568, touch: true },
] as const;

async function createPreambles({ integration: { client } }: ChromiumFixture): Promise<void> {
  const { revision } = await client.get<PreamblesSnapshot>('/api/v1/preambles');
  const definition = { enabled: false, content: '', scope: { type: 'global' } };
  const first = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
    expectedRevision: revision, preamble: { ...definition, title: 'Notes', content: 'Synthetic notes.' },
  });
  await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
    expectedRevision: first.snapshot.revision, preamble: { ...definition, title: 'Team', script },
  });
}

async function openPreambles(page: Page, baseUrl: string, phone: boolean): Promise<Locator> {
  await page.goto(baseUrl);
  if (phone) await page.getByRole('button', { name: 'Menu', exact: true }).click();
  await page.getByRole('button', { name: 'More actions' }).first().click();
  await page.getByRole('menuitem', { name: 'Preambles', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Preambles', exact: true });
  await dialog.getByRole('heading', { name: 'Team', exact: true }).waitFor();
  return dialog;
}

async function expectFits(target: Locator, width: number): Promise<void> {
  const bounds = await target.evaluate((element) => {
    const { left, right } = element.getBoundingClientRect();
    return { left, right, overflow: element.scrollWidth - element.clientWidth };
  });
  expect(bounds.left).toBeGreaterThanOrEqual(-1);
  expect(bounds.right).toBeLessThanOrEqual(width + 1);
  expect(bounds.overflow).toBeLessThanOrEqual(1);
}

async function isInsideScrollBody(target: Locator): Promise<boolean> {
  return target.evaluate((element) => {
    const body = element.closest('[data-slot="preambles-scroll-body"]')!.getBoundingClientRect();
    const { top, bottom } = element.getBoundingClientRect();
    return top >= body.top && bottom <= body.bottom;
  });
}

async function fakeStore(page: Page, chatId: string) {
  let revision = 1;
  const at = '2029-01-01T00:00:00.000Z';
  const entries = new Map<string, PreambleDataEntry>([
    ['origin', { key: 'origin', value: { type: 'text', text: 'Synthetic value' }, bytes: 17, updatedAt: at, chatId }],
  ]);
  const set = async (key: string, value: PreambleDataValue) => {
    entries.set(key, { key, value, bytes: value.text.length, updatedAt: at, chatId: null });
    revision += 1;
  };
  await page.route('**/api/v1/preambles/data**', async (route) => {
    const request = route.request();
    const body = request.postDataJSON();
    const stored = entries.get(body.key)?.value ?? null;
    if ('expected' in body && JSON.stringify(stored) !== JSON.stringify(body.expected)) {
      await route.fulfill({
        status: 409,
        json: { success: false, error: 'Changed', errorCode: 'PREAMBLE_DATA_CHANGED', retryable: false },
      });
      return;
    }
    if (request.method() === 'PUT') await set(body.key, body.value);
    if (request.method() === 'DELETE') entries.delete(body.key);
    if (request.url().endsWith('/clear')) entries.clear();
    const list = [...entries.values()];
    await route.fulfill({
      json: {
        state: 'ready', revision, entries: list,
        totalBytes: list.reduce((sum, entry) => sum + entry.bytes, 0),
      } satisfies PreambleDataResponse,
    });
  });
  return { set };
}

for (const viewport of viewports) {
  test(`edits the stored data of a script preamble on ${viewport.name}`, async () => {
    await withChromiumFixture(`preamble-storage-${viewport.name}`, async (fixture, markPhase) => {
      const { page, integration } = fixture;
      const { client } = integration;
      await createPreambles(fixture);
      const chatId = integration.newChatId();
      await client.startDirectChat({
        chatId, content: 'Synthetic chat', projectPath: integration.dirs.project,
        agent: integration.directAgents.openAi,
      });
      if (viewport.touch) {
        const cdp = await fixture.context.newCDPSession(page);
        await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
      }
      await page.setViewportSize(viewport);
      const store = await fakeStore(page, chatId);

      markPhase('opening the stored data from both places');
      const manager = await openPreambles(page, integration.garcon.baseUrl, viewport.touch);
      const row = manager.locator('[data-slot="preamble-row"]').filter({ hasText: 'Team' });
      await expectFits(row, viewport.width);
      expect(await manager.getByRole('button', { name: 'Stored data of Notes' }).count()).toBe(0);
      await manager.getByRole('button', { name: 'Edit Team' }).click();
      const form = page.getByRole('dialog', { name: 'Edit Preamble', exact: true });
      const storage = page.getByRole('dialog', { name: 'Stored data of Team', exact: true });
      await form.getByRole('button', { name: 'Stored data', exact: true }).click();
      await storage.getByText('origin', { exact: true }).waitFor();
      await storage.getByRole('button', { name: 'Close', exact: true }).click();
      await storage.waitFor({ state: 'detached' });
      await form.getByRole('button', { name: 'Cancel', exact: true }).click();
      await form.waitFor({ state: 'detached' });
      await manager.getByRole('button', { name: 'Stored data of Team' }).click();
      await storage.getByText('origin', { exact: true }).waitFor();
      await expectFits(storage, viewport.width);

      markPhase('adding a key');
      await storage.getByRole('button', { name: 'Add key' }).click();
      await storage.getByRole('textbox', { name: 'Key' }).fill('limit');
      await storage.getByRole('radio', { name: 'JSON' }).check();
      const value = storage.getByRole('textbox', { name: 'Value', exact: true });
      await value.fill('9007199254740993');
      if (viewport.touch) expect(await value.evaluate((node) => getComputedStyle(node).fontSize)).toBe('16px');
      await storage.getByRole('button', { name: 'Save', exact: true }).click();
      await storage.getByText('9007199254740993', { exact: true }).waitFor();

      markPhase('editing a key that changed meanwhile');
      await storage.getByRole('button', { name: 'Edit limit' }).click();
      await value.fill('5');
      await store.set('limit', { type: 'json', text: '4' });
      const current = storage.getByRole('textbox', { name: 'Value stored now' });
      await fixture.withExpectedConsoleErrors([/Failed to load resource: .* 409 .*/], async () => {
        await storage.getByRole('button', { name: 'Save', exact: true }).click();
        await storage.getByRole('button', { name: 'Save my value' }).and(storage.locator(':enabled')).waitFor();
      });
      expect(await isInsideScrollBody(current)).toBeTrue();
      expect(await current.inputValue()).toBe('4');
      expect(await storage.getByRole('textbox', { name: 'Your value' }).inputValue()).toBe('5');
      await expectFits(storage, viewport.width);
      await storage.getByRole('button', { name: 'Save my value' }).click();
      const edit = storage.getByRole('button', { name: 'Edit limit' });
      await edit.waitFor();
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Edit limit');

      markPhase('deleting a key');
      await storage.getByRole('button', { name: 'Delete limit' }).click();
      await page.getByRole('dialog', { name: 'Delete Key' }).getByRole('button', { name: 'Delete key' }).click();
      await edit.waitFor({ state: 'detached' });

      markPhase('opening the chat that made an entry');
      await storage.getByRole('button', { name: /^Changed by / }).click();
      await page.waitForURL(new RegExp(`/chat/${chatId}$`));
      await manager.waitFor({ state: 'detached' });

      markPhase('clearing everything');
      const again = await openPreambles(page, integration.garcon.baseUrl, viewport.touch);
      await again.getByRole('button', { name: 'Stored data of Team' }).click();
      await storage.getByRole('button', { name: 'Clear everything' }).click();
      await page.getByRole('dialog', { name: 'Clear Stored Data' })
        .getByRole('button', { name: 'Clear everything' }).click();
      await storage.getByText('This preamble has no stored data.').waitFor();
    });
  });
}
