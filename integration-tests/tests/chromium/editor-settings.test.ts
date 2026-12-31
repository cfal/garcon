import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { openPreambles, setViewport } from '../../support/preamble-dialog.js';
import { mockWorkflowAuthoring, openNewWorkflow, openWorkspace } from '../../support/workflow-browser.js';

async function openEditor({ page, integration }: ChromiumFixture, kind: string) {
  if (kind === 'Workflow') {
    await mockWorkflowAuthoring(page);
    await openWorkspace(page, integration);
    await openNewWorkflow(page);
  } else if (kind === 'Scheduled') {
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'New', exact: true }).click();
  } else {
    const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
    await dialog.getByRole('button', { name: 'New', exact: true }).click();
    await page.getByRole('menuitem', { name: kind }).click();
  }
  const editor = page.locator('.cm-content:visible').first();
  await expect(editor).toBeVisible();
  return editor;
}

for (const kind of ['Workflow', 'Markdown', 'Python', 'Scheduled']) {
  test(kind + ' editor settings and keyboard ownership', async () => {
    await withChromiumFixture('editor-settings-' + kind, async fixture => {
      const { page } = fixture;
      const editor = await openEditor(fixture, kind);
      const text = kind === 'Scheduled' || kind === 'Markdown';
      const gear = page.getByRole('button', { name: 'Editor settings' }).last();
      const lines = page.locator('.cm-lineNumbers:visible');
      const check = async (wrap: boolean, numbers: boolean) => {
        await expect.poll(() => editor.evaluate(el => el.classList.contains('cm-lineWrapping'))).toBe(wrap);
        await expect(lines).toHaveCount(numbers ? 1 : 0);
        if (text && !numbers) await expect(page.locator('.cm-foldGutter:visible')).toHaveCount(0);
      };
      await check(text, !text);
      if (kind === 'Scheduled') {
        await expect(editor).toBeFocused();
        await expect(editor).toHaveAttribute('spellcheck', 'true');
        await expect(editor).toHaveAttribute('autocapitalize', 'sentences');
      }
      if (text) {
        await editor.press('Tab');
        await expect(editor).not.toBeFocused();
        await editor.press('Shift+Tab');
        await expect(editor).not.toBeFocused();
      }
      await editor.press('Control+f');
      const find = page.getByRole('textbox', { name: 'Find', exact: true });
      await expect(find).toBeVisible();
      await find.press('Escape');
      await expect(find).toBeHidden();
      await expect(editor).toBeVisible();
      const font = () => editor.evaluate(el => getComputedStyle(el).fontSize);
      const initial = await font();
      await gear.click();
      await page.getByRole('menuitem', { name: /font size/i }).hover();
      await page.getByRole('menuitemradio').last().click();
      await expect.poll(font).not.toBe(initial);
      await page.keyboard.press('Escape');
      await expect(page.getByRole('menuitemcheckbox', { name: 'Word wrap' })).toBeHidden();
      await gear.click();
      const toggle = (name: string) => page.getByRole('menuitemcheckbox', { name }).click();
      await toggle('Word wrap');
      await toggle('Line numbers');
      await check(!text, text);
      await toggle('Vim mode');
      await page.keyboard.press('Escape');
      await expect(page.locator('.cm-vim-panel:visible')).toHaveCount(1);
      await editor.click();
      for (const key of ['i', 'v', ':']) {
        await editor.press(key);
        if (key === ':') await expect(page.locator('.cm-vim-panel input')).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(page.locator('.cm-vim-panel input')).toHaveCount(0);
        await expect(editor).toBeFocused();
      }
      if (text) {
        await editor.press('Tab');
        await expect(editor).not.toBeFocused();
      }
      const cdp = await page.context().newCDPSession(page);
      for (const width of [390, 320]) {
        await setViewport(page, cdp, { name: kind, width, height: 844, touch: true });
        await expect(gear).toBeInViewport({ ratio: 1 });
        await gear.click();
        await expect(page.getByRole('menuitemcheckbox', { name: 'Word wrap' })).toBeInViewport();
        await page.keyboard.press('Escape');
        await expect(page.getByRole('menuitemcheckbox', { name: 'Word wrap' })).toBeHidden();
      }
      await editor.press('Escape');
      await expect(editor).toBeHidden();
    });
  }, 90_000);
}

test('code and text wrapping and numbering stay independent across editors', async () => {
  await withChromiumFixture('editor-settings-isolation', async fixture => {
    const { page } = fixture;
    const change = async (kind: string, option: string) => {
      await openEditor(fixture, kind);
      await page.getByRole('button', { name: 'Editor settings' }).last().click();
      await page.getByRole('menuitemcheckbox', { name: option }).click();
      await page.keyboard.press('Escape');
    };
    await change('Markdown', 'Line numbers');
    await change('Python', 'Word wrap');
    await change('Python', 'Line numbers');
    const prompt = await openEditor(fixture, 'Scheduled');
    await expect(prompt).toHaveClass(/cm-lineWrapping/);
    await expect(page.locator('.cm-lineNumbers')).toBeVisible();
    await change('Scheduled', 'Word wrap');
    const workflow = await openEditor(fixture, 'Workflow');
    await expect(workflow).toHaveClass(/cm-lineWrapping/);
    await expect(page.locator('.cm-lineNumbers')).toHaveCount(0);
  });
}, 90_000);

for (const kind of ['Workflow', 'Markdown', 'Scheduled']) {
  test(kind + ' keeps unsaved Vim commands inside the editor', async () => {
    await withChromiumFixture('editor-settings-commands-' + kind, async fixture => {
      const { page } = fixture;
      const editor = await openEditor(fixture, kind);
      if (kind === 'Markdown') await page.getByRole('textbox', { name: 'Title' }).fill('Vim test');
      await page.getByRole('button', { name: 'Editor settings' }).last().click();
      await page.getByRole('menuitemcheckbox', { name: 'Vim mode' }).click();
      await page.keyboard.press('Escape');
      await page.locator('.cm-vim-panel').waitFor();
      await editor.focus();
      const escape = async () => {
        await page.keyboard.press('Escape');
        await expect(editor).toBeFocused();
        await expect(editor).toContainText('check draft');
      };
      await editor.press('i');
      await page.keyboard.type('# check draft');
      await escape();
      for (const key of ['v', 'd', 'c', 'y', 'g', '2', '"a']) {
        await page.keyboard.type(key);
        await escape();
      }
      await page.keyboard.type('/check');
      await page.keyboard.press('Enter');
      const match = editor.locator('.cm-searchMatch').first();
      await expect(match).toBeVisible();
      await escape();
      await expect(match).toBeHidden();
      if (kind === 'Workflow') {
        const now = Date.now();
        await page.clock.install({ time: now });
        await page.clock.pauseAt(now + 1000);
        await page.keyboard.type('iManual');
        await page.keyboard.press('Escape');
      }
      if (kind !== 'Scheduled') {
        await page.keyboard.type(':w');
        await page.keyboard.press('Enter');
        if (kind === 'Markdown') await expect(page.getByText('Saved', { exact: true })).toBeVisible();
        else await expect.poll(() => page.evaluate(() => Object.keys(localStorage)
          .some(key => key.startsWith('workflow_python_draft_v1_') && localStorage.getItem(key)?.includes('Manual')))).toBe(true);
      }
    });
  }, 90_000);
}

test('scheduled snippets replace a trigger with empty or CRLF text in one edit', async () => {
  await withChromiumFixture('editor-settings-snippets', async fixture => {
    const { page, integration } = fixture;
    for (const [expectedRevision, shortName, template] of [
      [0, 'empty', '{{arguments}}'],
      [1, 'lines', 'First\r\nSecond{{arguments}}'],
    ] as const) {
      await integration.client.post('/api/v1/snippets', {
        expectedRevision, snippet: { shortName, template, defaultArguments: '' },
      });
    }
    const editor = await openEditor(fixture, 'Scheduled');
    await page.getByRole('tab', { name: 'Destination' }).click();
    await page.locator('#scheduled-project-path').fill('.');
    const dismiss = page.locator('[data-slot="directory-browser-dismiss"]');
    if (await dismiss.isVisible()) await dismiss.click({ position: { x: 4, y: 4 } });
    await expect(page.locator('[data-slot="project-path-field"] .text-status-success-foreground')).toBeVisible();
    await page.getByRole('tab', { name: 'Prompt' }).click();
    for (const shortName of ['empty', 'lines']) {
      await editor.press('Control+a');
      await editor.pressSequentially('Before ;;');
      const palette = page.getByRole('dialog', { name: 'Insert Snippet', exact: true });
      await palette.getByRole('option', { name: new RegExp('^' + shortName) }).click();
      await page.getByRole('button', { name: 'Insert snippet', exact: true }).click();
      await expect(editor).toBeFocused();
      await expect(editor.locator('.cm-line')).toHaveText(shortName === 'empty' ? ['Before'] : ['Before First', 'Second']);
      await editor.press('Control+z');
      await expect(editor).toHaveText('Before ;;');
    }
  });
}, 90_000);

test('dismissing variables by clicking the title keeps focus there and numbers align with the prompt', async () => {
  await withChromiumFixture('scheduled-variable-focus', async fixture => {
    const { page } = fixture;
    const editor = await openEditor(fixture, 'Scheduled');
    await editor.pressSequentially('First line');
    await page.getByRole('button', { name: 'Insert variable' }).click();
    const title = page.locator('#scheduled-prompt-name');
    await title.click();
    await expect(page.getByRole('menu')).toBeHidden();
    await expect(title).toBeFocused();
    await page.getByRole('button', { name: 'Editor settings' }).click();
    await page.getByRole('menuitemcheckbox', { name: 'Line numbers' }).click();
    await page.keyboard.press('Escape');
    await expect.poll(() => editor.evaluate(element => {
      const scroller = element.closest('.cm-scroller')!;
      const box = scroller.getBoundingClientRect();
      const gutter = scroller.querySelector('.cm-gutters')!.getBoundingClientRect();
      const number = scroller.querySelector('.cm-lineNumbers .cm-gutterElement:last-child')!;
      const line = element.querySelector('.cm-line')!;
      return Math.max(Math.abs(gutter.top - box.top), Math.abs(gutter.bottom - box.bottom),
        Math.abs(number.getBoundingClientRect().top - line.getBoundingClientRect().top));
    })).toBeLessThanOrEqual(1);
  });
}, 90_000);
