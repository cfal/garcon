import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { Page } from 'playwright';
import type {
  Preamble,
  PreamblesMutationResponse,
  PreamblesSnapshot,
} from '../../../contract/preambles.js';
import type { SnippetsMutationResponse } from '../../../contract/snippets.js';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { openPreambles, waitForDialogAnimations } from '../../support/preamble-dialog.js';

const AMP_TITLE = 'Script: garcon-amp';
const SCRIPT_SHORT_NAME_PLACEHOLDER = 'review_context';

function pythonSource(name: string, description?: string): string {
  const desc = description ? `\ndescription="${description}",` : '';
  return [
    'def run_value(value):',
    '    return value',
    `preamble(name="${name}",${desc}`,
    'groups={"default": {"guidance": "Use the script."}})',
    '',
  ].join('\n');
}

async function addOwnScript(
  fixture: ChromiumFixture,
  title: string,
  shortName?: string,
  description?: string,
): Promise<Preamble> {
  const { client } = fixture.integration;
  const snapshot = await client.get<PreamblesSnapshot>('/api/v1/preambles');
  const response = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
    expectedRevision: snapshot.revision,
    preamble: {
      enabled: false,
      title,
      content: '',
      script: pythonSource(title, description),
      scope: { type: 'global' },
      ...(shortName !== undefined ? { snippetShortName: shortName } : {}),
    },
  });
  const created = response.snapshot.preambles.find((entry) => entry.title === title);
  if (!created) throw new Error(`Missing created script ${title}`);
  return created;
}

async function addSnippet(fixture: ChromiumFixture, shortName: string, template: string): Promise<void> {
  const { client } = fixture.integration;
  const snapshot = await client.get<{ revision: number }>('/api/v1/snippets');
  await client.post<SnippetsMutationResponse>('/api/v1/snippets', {
    expectedRevision: snapshot.revision,
    snippet: { shortName, template, defaultArguments: '' },
  });
}

async function fetchCatalog(fixture: ChromiumFixture): Promise<PreamblesSnapshot> {
  return fixture.integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
}

async function openEditorSettings(page: Page, title: string, expectField = true): Promise<void> {
  await page.getByRole('button', { name: `Edit ${title}`, exact: true }).click();
  await page.getByRole('heading', { name: 'Edit Preamble' }).waitFor();
  await page.getByRole('tab', { name: 'Settings', exact: true }).click();
  if (expectField) await page.locator('#preamble-snippet-short-name').waitFor();
}

async function backToList(page: Page): Promise<void> {
  await page.getByRole('button', { name: 'Back to preambles' }).click();
  await page.getByRole('button', { name: 'Restore built-in preambles' }).waitFor();
}

async function saveEditor(page: Page): Promise<void> {
  const save = page.getByRole('button', { name: 'Save', exact: true });
  await browserExpect(save).toBeEnabled();
  await save.click();
  await page.getByText('Saved', { exact: true }).waitFor();
}

async function openNewChatComposer(fixture: ChromiumFixture) {
  await fixture.page.goto(fixture.integration.garcon.baseUrl);
  await fixture.page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
  const input = fixture.page.getByPlaceholder('How can I help you today?');
  await input.waitFor();
  return input;
}

async function openDirectChat(fixture: ChromiumFixture) {
  const { client, newChatId, dirs, directAgents, garcon } = fixture.integration;
  const chatId = newChatId();
  const turn = await client.startDirectChat({
    chatId,
    content: 'Synthetic short-name conversation.',
    projectPath: dirs.project,
    agent: directAgents.openAi,
  });
  await client.waitForTurnTerminal(chatId, turn.turnId);
  await fixture.page.goto(`${garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`);
  const composer = fixture.page.getByPlaceholder('Reply...', { exact: true });
  await browserExpect(composer).toBeVisible();
  return composer;
}

function chipLabels(fixture: ChromiumFixture) {
  return fixture.page.locator('[data-composer] [data-slot="attached-preamble"]');
}

test('covers script short names end to end in one browser session', async () => {
  await withChromiumFixture('script-short-names-all', async (fixture) => {
    {
      const { page, integration } = fixture;
      const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
      const ampRow = dialog.getByRole('button', { name: `Edit ${AMP_TITLE}`, exact: true });
      await ampRow.waitFor();
      await browserExpect(ampRow.locator('span.font-mono')).toHaveText('amp');
      await browserExpect(ampRow.locator('[data-slot="preamble-built-in"]')).toBeVisible();

      await openEditorSettings(page, AMP_TITLE);
      const field = page.locator('#preamble-snippet-short-name');
      const help = page.locator('#preamble-snippet-short-name-help');
      const footer = page.locator('footer');
      await browserExpect(field).toHaveValue('amp');
      await browserExpect(field).toHaveAttribute('placeholder', SCRIPT_SHORT_NAME_PLACEHOLDER);
      await browserExpect(help).toContainText('to add this script');
      await browserExpect(help).not.toContainText('insert this text');
      await browserExpect(footer).not.toContainText('Saving makes this yours');

      await field.fill('zebra_quokka');
      await browserExpect(footer).toContainText('Changing the title or code makes this yours');
      await browserExpect(footer).not.toContainText('Saving makes this yours');
      await saveEditor(page);
      let catalog = await fetchCatalog(fixture);
      let amp = catalog.preambles.find((entry) => entry.title === AMP_TITLE)!;
      expect(amp.builtIn).toBeTrue();
      expect(amp.snippetShortName).toBe('zebra_quokka');

      await backToList(page);
      const filter = dialog.getByPlaceholder('Filter by title, text, or project path');
      await filter.fill('zebra_quokka');
      await browserExpect(ampRow).toBeVisible();
      await browserExpect(ampRow.locator('span.font-mono')).toHaveText('zebra_quokka');
      await browserExpect(dialog.getByRole('button', { name: 'Edit Script: garcon-ticket', exact: true })).toHaveCount(0);

      await openEditorSettings(page, AMP_TITLE);
      await browserExpect(field).toHaveValue('zebra_quokka');
      await field.fill('');
      await browserExpect(field).toHaveAttribute('placeholder', SCRIPT_SHORT_NAME_PLACEHOLDER);
      await saveEditor(page);
      catalog = await fetchCatalog(fixture);
      amp = catalog.preambles.find((entry) => entry.title === AMP_TITLE)!;
      expect(amp.builtIn).toBeTrue();
      expect(amp.snippetShortName).toBeUndefined();

      await page.reload();
      const reopened = await openPreambles(page, integration.garcon.baseUrl);
      const ampRowAfter = reopened.dialog.getByRole('button', { name: `Edit ${AMP_TITLE}`, exact: true });
      await ampRowAfter.waitFor();
      await browserExpect(ampRowAfter.locator('span.font-mono')).toHaveCount(0);
      await browserExpect(ampRowAfter.locator('[data-slot="preamble-built-in"]')).toBeVisible();
      await openEditorSettings(page, AMP_TITLE);
      await browserExpect(field).toHaveValue('');
      await browserExpect(field).toHaveAttribute('placeholder', SCRIPT_SHORT_NAME_PLACEHOLDER);
      await backToList(page);

      await openEditorSettings(page, 'Script: all calls', false);
      await browserExpect(page.locator('#preamble-snippet-short-name')).toHaveCount(0);
      await browserExpect(page.locator('label[for="preamble-snippet-short-name"]')).toHaveCount(0);
      await backToList(page);
      fixture.assertNoBrowserErrors();
    }

    {
      const { page, integration } = fixture;
      await openPreambles(page, integration.garcon.baseUrl);
      await openEditorSettings(page, AMP_TITLE);
      const field = page.locator('#preamble-snippet-short-name');
      await field.fill('task');
      await fixture.withExpectedConsoleErrors([/Failed to load resource: .* 409.*/], async () => {
        const save = page.getByRole('button', { name: 'Save', exact: true });
        await browserExpect(save).toBeEnabled();
        await save.click();
        const alert = page.getByRole('alert');
        await browserExpect(alert).toBeVisible();
        await browserExpect(alert).toContainText('already uses');
        await browserExpect(alert).toContainText('Script: garcon-task');
      });
      const catalog = await fetchCatalog(fixture);
      expect(catalog.preambles.find((entry) => entry.title === AMP_TITLE)?.snippetShortName).toBeUndefined();
      await field.fill('amp');
      await saveEditor(page);
      await backToList(page);
      fixture.assertNoBrowserErrors();
    }

    {
      const { page } = fixture;
      await addOwnScript(fixture, 'Own helper script', 'own_help');
      const composer = await openDirectChat(fixture);
      const chips = chipLabels(fixture);

      await composer.fill('/s own_help');
      await composer.press('Enter');
      await browserExpect(chips).toHaveCount(1);
      await browserExpect(chips.first().locator('span.max-w-48')).toHaveText('Own helper script');
      await browserExpect(chips.first().locator('span.max-w-48')).toHaveAttribute('title', 'Own helper script');

      await composer.fill('/s TASK');
      await composer.press('Enter');
      await browserExpect(chips).toHaveCount(2);
      await browserExpect(chips.nth(1).locator('span.max-w-48')).toHaveText('Script: garcon-task');
      await browserExpect(chips.nth(1).locator('span.max-w-48')).toHaveAttribute('title', 'Script: garcon-task');
      await browserExpect(composer).toHaveValue('');

      const palette = page.getByRole('dialog', { name: 'Insert Snippet' });
      const search = palette.getByRole('combobox', { name: 'Search snippets' });
      await composer.fill('/s garcon-amp');
      await fixture.withExpectedConsoleErrors([/Failed to load resource: .* 404.*/], async () => {
        await composer.press('Enter');
        await palette.waitFor();
        await browserExpect(search).toHaveValue('garcon-amp');
      });
      await browserExpect(chips).toHaveCount(2);
      const ampOption = palette.getByRole('option', { name: /^amp\b/ });
      await browserExpect(ampOption).toBeVisible();
      await browserExpect(ampOption.locator('span.block.truncate.text-xs')).toHaveText(
        'Script: garcon-amp · Oracle, Finder, Librarian, and Reporter specialists in delegated Garcon chats.',
      );
      await ampOption.click();
      await palette.waitFor({ state: 'detached' });
      await browserExpect(chips).toHaveCount(3);
      await browserExpect(chips.nth(2).locator('span.max-w-48')).toHaveText(AMP_TITLE);
      await browserExpect(chips.nth(2).locator('span.max-w-48')).toHaveAttribute('title', AMP_TITLE);
      await browserExpect(composer).toHaveValue('');

      await openNewChatComposer(fixture);
      await page.getByRole('button', { name: 'Edit preambles', exact: true }).click();
      const picker = page.getByRole('dialog', { name: 'Chat preambles' });
      await picker.waitFor();
      await waitForDialogAnimations(picker);
      const rowTitles = await picker.locator('[data-slot="chat-preamble-selection-row-title"]').allTextContents();
      expect(rowTitles).toContain(AMP_TITLE);
      fixture.assertNoBrowserErrors();
    }

    {
      const { page } = fixture;
      await addSnippet(fixture, 'alpha_snip', 'Alpha snippet template');
      await addSnippet(fixture, 'zulu_snip', 'Zulu snippet template');
      await addOwnScript(fixture, 'Beta own script', 'beta_own');
      await addOwnScript(fixture, 'Plain helper script', undefined, 'Plain description without name');
      const composer = await openDirectChat(fixture);

      await composer.pressSequentially(';;');
      const palette = page.getByRole('dialog', { name: 'Insert Snippet' });
      await palette.waitFor();
      const search = palette.getByRole('combobox', { name: 'Search snippets' });
      const ampOption = palette.getByRole('option', { name: /^amp\b/ });
      await ampOption.waitFor();

      await browserExpect(palette.getByRole('option', { name: /^alpha_snip\b/ })).toBeVisible();
      await browserExpect(palette.getByRole('option', { name: /^Plain helper script\b/ })).toBeVisible();
      const labels = await palette.getByRole('option').evaluateAll((options) =>
        options.map((option) => option.querySelector('.font-medium')?.textContent ?? ''),
      );
      const at = (label: string) => {
        const index = labels.indexOf(label);
        if (index < 0) throw new Error(`Missing palette label ${label}: ${labels.join(', ')}`);
        return index;
      };
      expect(at('alpha_snip')).toBeLessThan(at('amp'));
      expect(at('amp')).toBeLessThan(at('beta_own'));
      expect(at('beta_own')).toBeLessThan(at('zulu_snip'));
      expect(at('amp')).toBeLessThan(at('captain'));
      await browserExpect(ampOption.getByText('script', { exact: true })).toBeVisible();
      await browserExpect(ampOption.locator('svg.lucide-code')).toHaveCount(1);
      const ampDetail = ampOption.locator('span.block.truncate.text-xs');
      await browserExpect(ampDetail).toHaveText(
        'Script: garcon-amp · Oracle, Finder, Librarian, and Reporter specialists in delegated Garcon chats.',
      );
      const detailStyle = await ampDetail.evaluate((el) => {
        const st = getComputedStyle(el);
        return { whiteSpace: st.whiteSpace, textOverflow: st.textOverflow };
      });
      expect(detailStyle).toEqual({ whiteSpace: 'nowrap', textOverflow: 'ellipsis' });
      await browserExpect(
        palette.getByRole('option', { name: /^Plain helper script\b/ }).locator('span.block.truncate.text-xs'),
      ).toHaveText('Plain description without name');

      const namelessOption = palette.getByRole('option', { name: /^Plain helper script\b/ });
      await browserExpect(namelessOption.getByText('script', { exact: true })).toBeVisible();

      await search.fill('Oracle, Finder');
      await browserExpect(ampOption).toBeVisible();
      await search.fill('Beta own');
      await browserExpect(palette.getByRole('option', { name: /^beta_own\b/ })).toBeVisible();
      await search.fill('Plain helper');
      await browserExpect(namelessOption).toBeVisible();

      await search.fill('');
      await page.keyboard.press('Escape');
      await palette.waitFor({ state: 'detached' });
      await composer.fill('');
      await composer.pressSequentially(';;');
      await browserExpect(search).toBeFocused();
      await search.pressSequentially('am');
      await browserExpect(search).toHaveValue('am');
      await browserExpect(ampOption).toBeVisible();
      await ampOption.click();
      await palette.waitFor({ state: 'detached' });
      const chips = chipLabels(fixture);
      await browserExpect(chips).toHaveCount(1);
      await browserExpect(chips.first().locator('span.max-w-48')).toHaveText(AMP_TITLE);
      await browserExpect(chips.first().locator('span.max-w-48')).toHaveAttribute('title', AMP_TITLE);
      await browserExpect(composer).toHaveValue('');

      await composer.pressSequentially(';;');
      await palette.waitFor();
      await search.fill('Plain helper');
      await namelessOption.click();
      await palette.waitFor({ state: 'detached' });
      await browserExpect(chips).toHaveCount(2);
      await browserExpect(chips.nth(1).locator('span.max-w-48')).toHaveText('Plain helper script');
      await browserExpect(chips.nth(1).locator('span.max-w-48')).toHaveAttribute('title', 'Plain helper script');
      fixture.assertNoBrowserErrors();
    }

    fixture.assertNoBrowserErrors();
  });
}, 300_000);
