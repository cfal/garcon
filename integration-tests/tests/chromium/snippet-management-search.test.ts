import { expect, test } from 'bun:test';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { openPreambles, setViewport } from '../../support/preamble-dialog.js';

test('search and edit a prompt by alias, default arguments and body across screen sizes', async () => {
  await withChromiumFixture('prompt-library-search', async ({ page, integration, context }) => {
    const { revision } = await integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
    await integration.client.post<PreamblesMutationResponse>('/api/v1/preambles', {
      expectedRevision: revision,
      preamble: {
        title: 'Audit change', snippetShortName: 'audit_change', content: 'Inspect permissions {{arguments}}',
        defaultArguments: 'staged diff', enabled: false, scope: { type: 'global' },
      },
    });
    const cdp = await context.newCDPSession(page);
    for (const viewport of [
      { name: 'desktop', width: 1440, height: 900, touch: false },
      { name: 'phone', width: 390, height: 844, touch: true },
      { name: 'narrow phone', width: 320, height: 568, touch: true },
    ]) {
      await setViewport(page, cdp, viewport);
      const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
      const search = dialog.getByRole('searchbox');
      for (const query of ['AUDIT_CHANGE', 'staged diff', 'Inspect permissions']) {
        await search.fill(query);
        await dialog.getByRole('radio', { name: viewport.touch ? 'Prompts' : 'Prompts 1' }).waitFor();
        expect(await dialog.getByRole('article').count()).toBe(1);
      }
      await dialog.getByRole('button', { name: 'Edit Audit change' }).click();
      await page.getByRole('tab', { name: 'Settings' }).click();
      expect(await page.getByRole('textbox', { name: 'Alias' }).inputValue()).toBe('audit_change');
      expect(await page.getByRole('textbox', { name: 'Default arguments' }).inputValue()).toBe('staged diff');
      await page.getByRole('button', { name: 'Back to prompts and scripts' }).click();
      expect(await search.inputValue()).toBe('Inspect permissions');
      await search.fill('nonexistent-query');
      await dialog.getByText('No matching prompts and scripts').waitFor();
      expect(await dialog.getByRole('button', { name: 'New', exact: true }).isEnabled()).toBe(true);
    }
  });
}, 90_000);
