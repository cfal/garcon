import { expect, test } from 'bun:test';
import type { Locator } from 'playwright';
import type { PreambleDataResponse, PreambleDataValue } from '../../../contract/preamble-data.js';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import { type ChromiumFixture, withChromiumFixture } from '../../support/chromium-fixture.js';
import { openPreambles, setViewport } from '../../support/preamble-dialog.js';
import { withTimeout } from '../../support/deferred.js';
import { completeScript, prepareScriptWorkspace, workflowDecision } from '../../support/garcon-script.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';

const script = `def remember(value):
    set_preamble_data("origin", value)
    return get_preamble_data("origin")

preamble(name="Team", groups={"default": {"guidance": "Call remember(value).", "exports": [remember]}})
`;
const dataRoute = '/api/v1/preambles/data';
const models: PreambleDataValue = { type: 'json', text: '{"review":"small","write":"medium"}' };

const viewports = [
  { name: 'desktop', width: 1_440, height: 900, touch: false },
  { name: 'phone', width: 320, height: 568, touch: true },
] as const;

async function createPreambles({ integration: { client } }: ChromiumFixture): Promise<string> {
  const { revision } = await client.get<PreamblesSnapshot>('/api/v1/preambles');
  const definition = { enabled: false, content: '', scope: { type: 'global' } };
  const first = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
    expectedRevision: revision, preamble: { ...definition, title: 'Notes', content: 'Synthetic notes.' },
  });
  const { snapshot } = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
    expectedRevision: first.snapshot.revision, preamble: { ...definition, title: 'Team', script },
  });
  return snapshot.preambles.find(({ title }) => title === 'Team')!.id;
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

async function writeEntries(fixture: IntegrationFixture, id: string) {
  const { client, fakeProviders: { openAi }, directAgents } = fixture;
  const chatId = fixture.newChatId();
  const content = 'Synthetic chat';
  const request = openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
  const turn = await client.startDirectChat({
    chatId, content, projectPath: fixture.dirs.project, agent: directAgents.openAi, orderedPreambleIds: [id],
  });
  await withTimeout(request.received, 15_000, () => 'Missing script prompt');
  const result = await completeScript(
    fixture, chatId, turn.turnId, request, 'return remember("Written by a chat")', workflowDecision(client, chatId),
  );
  expect(result).toMatchObject({ status: 'ok' });
  const set = (key: string, value: PreambleDataValue, expected: PreambleDataValue | null = null) =>
    client.put(dataRoute, { id, key, value, expected });
  await set('greeting', { type: 'text', text: 'Hello' });
  await set('models', models);
  await set('review:prompt', {
    type: 'text', text: 'Review the synthetic change.\n\n' + 'Report each finding with its cause. '.repeat(40),
  });
  return { chatId, set };
}

for (const viewport of viewports) {
  test(`edits the stored data of a script preamble on ${viewport.name}`, async () => {
    await withChromiumFixture(`preamble-storage-${viewport.name}`, async (fixture, markPhase) => {
      const { page, integration } = fixture;
      const { client } = integration;
      const id = await createPreambles(fixture);
      const { chatId, set } = await writeEntries(integration, id);
      await setViewport(page, await fixture.context.newCDPSession(page), viewport);

      markPhase('opening the stored data from both places');
      const { dialog: manager } = await openPreambles(page, integration.garcon.baseUrl);
      await manager.getByRole('button', { name: 'Edit Team' }).waitFor();
      const row = manager.locator('[data-slot="preamble-row"]').filter({ has: page.getByRole('button', { name: 'Edit Team', exact: true }) });
      await expectFits(row, viewport.width);
      await manager.getByRole('button', { name: 'More actions for Notes' }).click();
      await page.getByRole('menuitem', { name: 'Delete Notes' }).waitFor();
      expect(await page.getByRole('menuitem', { name: 'Script data' }).count()).toBe(0);
      await page.keyboard.press('Escape');
      await manager.getByRole('button', { name: 'Edit Team' }).click();
      const form = page.getByRole('dialog', { name: 'Edit prompt or script', exact: true });
      const storage = form;
      await form.getByRole('tab', { name: 'Data', exact: true }).click();
      await storage.getByText('origin', { exact: true }).waitFor();
      await form.getByRole('button', { name: 'Back to prompts and scripts' }).click();
      await manager.getByRole('button', { name: 'More actions for Team' }).click();
      await page.getByRole('menuitem', { name: 'Script data' }).click();
      await storage.getByText('origin', { exact: true }).waitFor();
      await expectFits(storage, viewport.width);

      markPhase('adding a key');
      await storage.getByRole('button', { name: 'Add key' }).click();
      await storage.getByRole('textbox', { name: 'Key' }).fill('item  limit');
      await storage.getByRole('radio', { name: 'JSON' }).check();
      const value = storage.getByRole('textbox', { name: 'Value', exact: true });
      await value.fill('9007199254740993');
      await value.press('Escape');
      const question = page.getByRole('dialog', { name: 'Discard unsaved changes?' });
      await question.getByRole('button', { name: 'Discard', exact: true }).click();
      await storage.getByRole('button', { name: 'Add key' }).click();
      await storage.getByRole('textbox', { name: 'Key' }).fill('item  limit');
      await storage.getByRole('radio', { name: 'JSON' }).check();
      await value.fill('9007199254740993');
      await form.getByRole('textbox', { name: 'Title' }).fill('Renamed');
      await form.getByRole('button', { name: 'Save', exact: true }).click();
      await form.getByRole('button', { name: 'Save', exact: true }).waitFor();
      expect(await value.inputValue()).toBe('9007199254740993');
      if (!viewport.touch) {
        await page.mouse.click(2, 2);
        const discard = page.getByRole('dialog', { name: 'Discard unsaved changes?' });
        await discard.getByRole('button', { name: 'Keep editing' }).click();
        expect(await value.inputValue()).toBe('9007199254740993');
      }
      if (viewport.touch) expect(await value.evaluate((node) => getComputedStyle(node).fontSize)).toBe('16px');
      await storage.getByRole('button', { name: 'Save value', exact: true }).click();
      await storage.getByText('9007199254740993', { exact: true }).waitFor();

      markPhase('editing a key that changed meanwhile');
      await storage.getByRole('button', { name: 'Edit models' }).click();
      await value.fill('{"review":"mine"}');
      const theirs = JSON.stringify({ notes: 'long  value '.repeat(60), review: 'theirs' });
      await set('models', { type: 'json', text: theirs }, models);
      const current = storage.getByRole('alert');
      await fixture.withExpectedConsoleErrors([/Failed to load resource: .* 409 .*/], async () => {
        await storage.getByRole('button', { name: 'Save value', exact: true }).click();
        await current.waitFor();
      });
      expect(await isInsideScrollBody(current)).toBeTrue();
      expect(await current.textContent()).toContain(`Value stored now (JSON):\n${theirs}`);
      expect(await current.evaluate((node) => node.scrollHeight > node.clientHeight)).toBeTrue();
      expect(await value.inputValue()).toBe('{"review":"mine"}');
      await expectFits(storage, viewport.width);
      await storage.getByRole('button', { name: 'Save value', exact: true }).click();
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Edit models');
      const saved = await client.post<PreambleDataResponse>(dataRoute, { id });
      if (saved.state !== 'ready') throw new Error(saved.error);
      expect(saved.entries.find(({ key }) => key === 'item  limit')?.value).toEqual({ type: 'json', text: '9007199254740993' });
      expect(JSON.parse(saved.entries.find(({ key }) => key === 'models')!.value.text)).toEqual({ review: 'mine' });

      markPhase('deleting a key');
      expect(await storage.innerText()).toContain('item  limit');
      const edit = storage.getByRole('button', { name: 'Edit item limit' });
      await storage.getByRole('button', { name: 'Delete item limit' }).click();
      const confirmation = page.getByRole('dialog', { name: 'Delete Key' });
      expect(await confirmation.innerText()).toContain('item  limit');
      await confirmation.getByRole('button', { name: 'Delete key' }).click();
      await edit.waitFor({ state: 'detached' });

      markPhase('opening the chat that made an entry');
      await storage.getByRole('button', { name: /^Changed by / }).click();
      await page.waitForURL(new RegExp(`/chat/${chatId}$`));
      await manager.waitFor({ state: 'detached' });

      markPhase('clearing everything');
      const { dialog: again } = await openPreambles(page, integration.garcon.baseUrl);
      await again.getByRole('button', { name: 'More actions for Renamed' }).click();
      await page.getByRole('menuitem', { name: 'Script data' }).click();
      await storage.getByRole('button', { name: 'Clear everything' }).click();
      await page.getByRole('dialog', { name: 'Clear Stored Data' })
        .getByRole('button', { name: 'Clear everything' }).click();
      await storage.getByText('No script data yet.').waitFor();
    }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({ preamble_data: 'allow' }) });
  });
}
