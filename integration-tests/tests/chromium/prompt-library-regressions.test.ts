import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { expect as check } from 'playwright/test';
import { PREAMBLE_FILE_CONTEXT_SEPARATOR, type PreamblesSnapshot } from '../../../contract/preambles.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { openPreambles, setViewport } from '../../support/preamble-dialog.js';
import { addLibraryPrompt } from '../../support/library-prompt.js';
import { Deferred } from '../../support/deferred.js';

const entries = '/api/v1/preambles';

test('turning Automatic off with a duplicate folder never broadens a later activation', async () => {
  await withChromiumFixture('prompt-library-scope', async ({ page, integration }) => {
    const { client } = integration;
    const { revision } = await client.get<PreamblesSnapshot>(entries);
    const root = integration.dirs.project;
    await mkdir(root + '/sub');
    await client.post(entries, {
      expectedRevision: revision,
      preamble: {
        title: 'Restricted',
        enabled: true,
        content: 'Internal guidance',
        scope: {
          type: 'project-paths',
          rules: [
            { projectPath: root, includeNested: true },
            { projectPath: root + '/sub', includeNested: true },
          ],
        },
      },
    });
    const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
    await dialog.getByRole('button', { name: 'Edit Restricted' }).click();
    await page.getByRole('tab', { name: 'Settings' }).click();
    const paths = page.getByRole('textbox', { name: 'Project path', exact: true });
    await paths.last().fill(await paths.first().inputValue());
    const automatic = page.getByRole('switch', { name: 'Automatic in new chats' });
    await automatic.click();
    const save = page.getByRole('button', { name: 'Save', exact: true });
    await save.click();
    await check(page.getByText('Saved', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Back to prompts and scripts' }).click();
    await dialog.getByRole('switch', { name: 'Include Restricted by default' }).click();
    await check(dialog.getByRole('switch', { name: 'Exclude Restricted from defaults' })).toBeVisible();
    const saved = (await client.get<PreamblesSnapshot>(entries)).preambles.find(
      (p) => p.title === 'Restricted',
    );
    expect(saved?.scope).toEqual({
      type: 'project-paths',
      rules: [{ projectPath: root, includeNested: true }],
    });
  });
});

test('All calls gains Settings only after saving custom text', async () => {
  await withChromiumFixture('prompt-library-all-calls', async ({ page, integration }) => {
    const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
    await dialog.getByRole('button', { name: /Edit .*all calls/i }).click();
    const settings = page.getByRole('tab', { name: 'Settings' });
    const text = page.getByRole('textbox', { name: 'Prompt text', exact: true });
    await check(text).toBeVisible();
    await check(settings).toHaveCount(0);
    await text.fill('Only the calls used by my team.');
    await check(settings).toHaveCount(0);
    await page.getByRole('button', { name: 'Save', exact: true }).click();
    await settings.click();
    await check(page.getByRole('textbox', { name: 'Alias', exact: true })).toBeEnabled();
  });
});

test('edit highlighted prompt survives an in-flight catalog refresh', async () => {
  await withChromiumFixture('prompt-library-refresh', async ({ page, integration }) => {
    const { client } = integration;
    await addLibraryPrompt(client, 'alpha', 'Review this');
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    await page.getByRole('button', { name: 'New', exact: true }).click();
    const editor = page.getByRole('dialog', { name: 'Add Scheduled Prompt' });
    await editor.getByRole('tab', { name: 'Destination' }).click();
    await editor.locator('#scheduled-project-path').fill('.');
    const dismiss = page.locator('[data-slot="directory-browser-dismiss"]');
    if (await dismiss.isVisible()) await dismiss.click({ position: { x: 4, y: 4 } });
    await check(
      editor.locator('[data-slot="project-path-field"] .text-status-success-foreground'),
    ).toBeVisible();
    await editor.getByRole('tab', { name: 'Prompt' }).click();
    const text = editor.getByRole('textbox', { name: 'Prompt', exact: true });
    await text.fill('Keep this draft');
    await editor.getByRole('button', { name: 'Add a prompt', exact: true }).click();
    const palette = page.getByRole('dialog', { name: 'Add a prompt', exact: true });
    await palette.getByRole('combobox').fill('alpha');
    const edit = palette.getByRole('button', { name: /Edit .*alpha/ });
    await edit.waitFor();
    const resume = new Deferred<void>();
    await page.route('**/api/v1/preambles', async (r) => {
      await resume.promise;
      await r.continue();
    });
    const started = page.waitForRequest('**/api/v1/preambles');
    try {
      await addLibraryPrompt(client, 'beta', 'Another entry');
      await started;
      await edit.click();
      await palette.waitFor({ state: 'hidden' });
      await page
        .getByRole('dialog', { name: /Prompts & scripts|Edit prompt or script/ })
        .first()
        .waitFor();
    } finally {
      resume.resolve(undefined);
    }

    await check(page.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue('alpha');
  });
});

test('Automatic search never offers to move a sole result past a hidden entry', async () => {
  await withChromiumFixture('prompt-library-order', async ({ page, integration }) => {
    const { client } = integration;
    for (const title of ['first', 'middle', 'last']) {
      const { revision } = await client.get<PreamblesSnapshot>(entries);
      await client.post(entries, {
        expectedRevision: revision,
        preamble: { title, enabled: true, content: title, scope: { type: 'global' } },
      });
    }
    const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
    await dialog
      .getByRole('radio', { name: /^Automatic/ })
      .locator('..')
      .click();
    await dialog.getByRole('searchbox').fill('middle');
    await check(dialog.getByRole('article')).toHaveCount(1);
    await dialog.getByRole('button', { name: 'More actions for middle' }).click();
    await page.getByRole('menuitem', { name: 'Edit middle' }).waitFor();
    for (const name of ['Move up', 'Move down']) {
      const move = page.getByRole('menuitem', { name });
      if (await move.isVisible()) await check(move).toBeDisabled();
    }
  });
});

test('save shortcut in default arguments', async () => {
  await withChromiumFixture('ps-shortcut', async ({ page, integration }) => {
    const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
    await dialog.getByRole('button', { name: 'New', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Prompt', exact: true }).click();
    await page.getByRole('textbox', { name: 'Title', exact: true }).fill('Shortcut');
    await page.getByRole('textbox', { name: 'Prompt text', exact: true }).fill('Check {{arguments}}');
    await page.getByRole('tab', { name: 'Settings' }).click();
    const args = page.getByRole('textbox', { name: 'Default arguments' });
    await args.fill('All');
    await check(page.getByRole('button', { name: 'Save', exact: true })).toBeEnabled();
    await args.press('Control+Enter');
    await check(page.getByRole('heading', { name: 'Edit prompt or script' })).toBeVisible();
  });
});

test('reserved separator warning stays clear of long phone titles', async () => {
  await withChromiumFixture('prompt-library-reserved', async ({ page, integration, context }) => {
    const cdp = await context.newCDPSession(page);
    await setViewport(page, cdp, { name: 'phone', width: 390, height: 844, touch: true });
    const title = 'Use the full agenda from my project notes';
    const { revision } = await integration.client.get<PreamblesSnapshot>(entries);
    await integration.client.post(entries, {
      expectedRevision: revision,
      preamble: {
        title,
        enabled: false,
        scope: { type: 'global' },
        content: 'Manual text' + PREAMBLE_FILE_CONTEXT_SEPARATOR + 'tail',
      },
    });
    const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
    const heading = await dialog.getByText(title, { exact: true }).boundingBox();
    const warning = await dialog.getByText(/This text contains a reserved/).boundingBox();
    if (!heading || !warning) throw new Error('Missing title or warning');
    const intersects =
      heading.x + heading.width > warning.x &&
      heading.x < warning.x + warning.width &&
      heading.y + heading.height > warning.y &&
      heading.y < warning.y + warning.height;
    expect(intersects).toBeFalse();
  });
});
