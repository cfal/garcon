import { expect, test } from 'bun:test';
import { chromium } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import { closeChromiumBrowser, withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { clickWorkspaceWindowAddAction, collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { setTypography } from '../../support/typography.js';
import { setViewportAndFit } from '../../support/viewport-fit.js';

async function withVisibleScrollbars(name: string, run: (fixture: ChromiumFixture) => Promise<void>): Promise<void> {
  const browser = await chromium.launch({ headless: true, ignoreDefaultArgs: ['--hide-scrollbars'] });
  try {
    await withChromiumFixture(name, run, undefined, {}, browser);
  } finally {
    await closeChromiumBrowser(browser);
  }
}

test('font completion and cached font changes refit existing text without editing', async () => {
  await withChromiumFixture('terminal-font-textarea', async ({ page, integration, assertNoBrowserErrors }) => {
    let releaseFont!: () => void;
    const fontReady = new Promise<void>((resolve) => { releaseFont = resolve; });
    await page.route('**/DepartureMono*.woff2', async (route) => {
      await fontReady;
      await route.continue();
    });
    try {
      await page.addInitScript(seedLocalSettings, {
        interfaceFont: 'departure-mono',
        reduceMotion: true,
      });
      await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
      await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
      await page.getByRole('status', { name: 'Loading chat defaults...' }).waitFor({ state: 'detached' });
      const input = page.locator('[data-slot="new-chat-composer"] textarea');
      await input.evaluate((node: HTMLTextAreaElement) => {
        node.style.cssText = 'width:300px;font-size:16px;line-height:24px;padding:0;border:0';
      });
      await input.fill('i'.repeat(62));
      await browserExpect(input).toHaveCSS('height', '48px');
      expect(await page.evaluate(() => document.fonts.check('16px "Departure Mono"'))).toBe(false);
      releaseFont();
      await page.evaluate(() => document.fonts.ready);
      await browserExpect(input).toHaveCSS('height', '72px');
      expect(await input.evaluate(node => node.scrollHeight <= node.clientHeight)).toBe(true);
      await setTypography(page, { interfaceFont: 'default' });
      await browserExpect.poll(() => input.evaluate(node => node.clientHeight)).toBeLessThan(72);
      await setTypography(page, { interfaceFont: 'departure-mono' });
      await browserExpect(input).toHaveCSS('height', '72px');
      await browserExpect(input).toHaveValue('i'.repeat(62));
      assertNoBrowserErrors();
    } finally {
      releaseFont();
    }
  });
}, 60_000);

test('composer grows a line at a time, shrinks, caps long drafts, and refits wrapping without losing focus', async () => {
  await withChromiumFixture('content-sized-composer', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({ chatId, content: 'Synthetic sizing conversation', projectPath: integration.dirs.project, agent: integration.directAgents.anthropic });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const input = page.getByPlaceholder('Reply...', { exact: true });
    const composer = page.locator('[data-composer]');
    const original = await composer.elementHandle();
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await input.fill('');
      await browserExpect(input).toHaveCSS('height', width === 1440 ? '52px' : '48px');
      await input.fill('Synthetic short draft');
      await browserExpect(input).toHaveCSS('height', width === 1440 ? '52px' : '48px');
      await input.fill('Synthetic first line\nSynthetic second line');
      await browserExpect(input).toHaveCSS('height', width === 1440 ? '76px' : '72px');
      await input.fill('Synthetic first line\nSynthetic second line\nSynthetic third line');
      await browserExpect(input).toHaveCSS('height', width === 1440 ? '100px' : '96px');
      expect(await input.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(false);
      await input.fill(Array.from({ length: 24 }, (_, i) => `Synthetic draft line ${i}`).join('\n'));
      await browserExpect(input).toHaveCSS('height', width === 1440 ? '300px' : '150px');
      expect(await input.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
      await input.fill('');
      await browserExpect(input).toHaveCSS('height', width === 1440 ? '52px' : '48px');
      expect(await page.evaluate(node => document.querySelector('[data-composer]') === node, original)).toBe(true);
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await input.fill('Review the layout while preserving keyboard focus and the current draft. '.repeat(5));
    await browserExpect.poll(() => input.evaluate(node => node.clientHeight)).toBeGreaterThan(52);
    const wideHeight = await input.evaluate(node => node.clientHeight);
    await page.setViewportSize({ width: 1100, height: 900 });
    await browserExpect.poll(() => input.evaluate(node => node.clientHeight)).toBeGreaterThan(wideHeight);
    expect(await input.evaluate(node => document.activeElement === node)).toBe(true);
    assertNoBrowserErrors();
  });
}, 180_000);

test('New Chat grows from one line and a scheduled prompt fills its panel', async () => {
  await withChromiumFixture('content-sized-prompt-forms', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
    await page.getByRole('status', { name: 'Loading chat defaults...' }).waitFor({ state: 'detached' });
    const input = page.locator('[data-slot="new-chat-composer"] textarea');
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await browserExpect.poll(() => input.evaluate(node => node.clientHeight)).toBeLessThanOrEqual(52);
      await input.fill(Array.from({ length: 24 }, () => 'Synthetic prompt line').join('\n'));
      await browserExpect(input).toHaveCSS('height', '300px');
      await input.fill('');
      await browserExpect.poll(() => input.evaluate(node => node.clientHeight)).toBeLessThanOrEqual(52);
    }
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({ chatId, content: 'Synthetic schedule target', projectPath: integration.dirs.project, agent: integration.directAgents.anthropic });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    const snapshot = await integration.client.getScheduledPrompts();
    await integration.client.createScheduledPrompt({ expectedRevision: snapshot.revision, scheduledPrompt: {
      target: { type: 'existing-chat', chatId, busyBehavior: 'skip' },
      prompt: 'Synthetic restored prompt',
      schedule: { type: 'recurring', firstRunAtUtc: new Date(Math.ceil((Date.now() + 3_600_000) / 60_000) * 60_000).toISOString(), intervalMinutes: 1440, endAtUtc: null },
    } });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    await page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true }).getByRole('button', { name: 'Edit Synthetic restored prompt', exact: true }).first().click();
    const editor = page.getByRole('dialog', { name: 'Edit Scheduled Prompt', exact: true });
    const prompt = editor.getByRole('textbox', { name: 'Prompt', exact: true });
    await browserExpect(prompt).toHaveText('Synthetic restored prompt');
    const scroller = editor.locator('.cm-scroller');
    for (const width of [1440, 390]) {
      await setViewportAndFit(page, editor, { width, height: 900 });
      const gaps = () => scroller.evaluate(element => {
        const tools = element.closest('[role="tabpanel"]')!.querySelector('[data-prompt-tools]')!;
        const panel = tools.parentElement!.parentElement!.getBoundingClientRect();
        const toolbar = tools.getBoundingClientRect();
        const field = element.closest('.cm-editor')!.getBoundingClientRect();
        return {
          left: Math.round(field.left - panel.left),
          right: Math.round(panel.right - field.right),
          top: Math.round(field.top - panel.top),
          bottom: Math.round(toolbar.top - field.bottom),
          panelBottom: Math.round(panel.bottom - toolbar.bottom),
        };
      });
      await browserExpect.poll(gaps).toEqual({ left: 1, right: 1, top: 1, bottom: 0, panelBottom: 1 });
      const height = await scroller.evaluate(element => element.clientHeight);
      await prompt.press('Control+a');
      await page.keyboard.insertText(Array.from({ length: 60 }, () => 'Synthetic scheduled line').join('\n'));
      await browserExpect.poll(() => scroller.evaluate(element => element.scrollHeight > element.clientHeight)).toBe(true);
      expect(await scroller.evaluate(element => element.clientHeight)).toBe(height);
      await scroller.evaluate(element => { element.scrollTop = 0; });
      await scroller.hover();
      await page.mouse.wheel(0, 200);
      await browserExpect.poll(() => scroller.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
      await prompt.press('Control+a');
      await page.keyboard.insertText('Synthetic restored prompt');
      await browserExpect.poll(() => scroller.evaluate(element => element.scrollHeight)).toBe(height);
    }
    assertNoBrowserErrors();
  });
}, 180_000);

test('ticket descriptions rest at three lines, grow with typing, and shrink on clear', async () => {
  await withChromiumFixture('content-sized-ticket-text', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.goto(integration.garcon.baseUrl);
    await collapseCanonicalFilesWindow(page);
    await clickWorkspaceWindowAddAction(page, 'Open Tickets');
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await page.getByRole('button', { name: 'New ticket', exact: true }).click();
      const dialog = page.getByRole('dialog');
      const input = dialog.getByLabel('Description', { exact: true });
      await browserExpect(input).toHaveCSS('height', '76px');
      await input.fill(Array.from({ length: 4 }, () => 'Synthetic description line').join('\n'));
      await browserExpect(input).toHaveCSS('height', '96px');
      await input.fill(Array.from({ length: 30 }, () => 'Synthetic description line').join('\n'));
      await browserExpect(input).toHaveCSS('height', '300px');
      expect(await input.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
      await input.fill('');
      await browserExpect(input).toHaveCSS('height', '76px');
      if (width === 390) expect(await input.evaluate(node => Number.parseFloat(getComputedStyle(node).fontSize))).toBeGreaterThanOrEqual(16);
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await dialog.waitFor({ state: 'hidden' });
    }
    assertNoBrowserErrors();
  });
}, 180_000);

test('the latest message stays in view while the composer grows over a long transcript', async () => {
  await withChromiumFixture('content-sized-composer-transcript', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const content = Array.from({ length: 14 }, (_, i) => `Synthetic transcript paragraph ${i + 1}.`).join('\n\n');
    const first = await integration.client.startDirectChat({ chatId, content, projectPath: integration.dirs.project, agent: integration.directAgents.anthropic });
    await integration.client.waitForTurnTerminal(chatId, first.turnId);
    for (let turn = 0; turn < 2; turn += 1) {
      const next = await integration.client.runDirectChat({ chatId, content: `${content}\n\nSynthetic turn ${turn}`, agent: integration.directAgents.anthropic });
      await integration.client.waitForTurnTerminal(chatId, next.turnId);
    }
    await integration.client.waitForProcessing(chatId, false);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const input = page.getByPlaceholder('Reply...', { exact: true });
      const viewport = page.locator('[data-chat-scroll-viewport]').first();
      const distanceFromBottom = () => viewport.evaluate(node => Math.round(node.scrollHeight - node.scrollTop - node.clientHeight));
      await input.waitFor();
      expect(await viewport.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
      await input.fill('');
      await browserExpect.poll(distanceFromBottom).toBeLessThanOrEqual(1);
      await input.click();
      for (let line = 1; line <= 5; line += 1) {
        const height = await input.evaluate(node => node.clientHeight);
        await page.keyboard.type(`Synthetic typed line ${line}`);
        await page.keyboard.press('Shift+Enter');
        await browserExpect.poll(() => input.evaluate(node => node.clientHeight)).toBeGreaterThan(height);
        await browserExpect.poll(distanceFromBottom).toBeLessThanOrEqual(1);
      }
    }
    assertNoBrowserErrors();
  });
}, 180_000);

test('a wrapped draft is sized at its full width, not the width a scrollbar would leave', async () => {
  await withVisibleScrollbars('content-sized-scrollbar-wrap', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({ chatId, content: 'Synthetic wrapping conversation', projectPath: integration.dirs.project, agent: integration.directAgents.anthropic });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const input = page.getByPlaceholder('Reply...', { exact: true });
    await input.fill(Array.from({ length: 40 }, (_, i) => `Synthetic draft line ${i}`).join('\n'));
    await browserExpect(input).toHaveCSS('height', '300px');
    const scrollbarWidth = await input.evaluate((node: HTMLElement) => node.offsetWidth - node.clientWidth);
    expect(scrollbarWidth).toBeGreaterThan(0);
    await input.fill('');
    await browserExpect(input).toHaveCSS('height', '52px');
    const boundary = await input.evaluate((node: HTMLTextAreaElement) => {
      const { height, overflowY } = node.style;
      node.style.height = 'auto';
      const heightWith = (overflow: string, value: string): number => {
        node.style.overflowY = overflow;
        node.value = value;
        return node.scrollHeight;
      };
      let found: { draft: string; height: number } | null = null;
      for (let seed = 1; seed <= 40 && !found; seed += 1) {
        let state = seed;
        const random = (): number => (state = (state * 1103515245 + 12345) % 2147483648) / 2147483648;
        let draft = '';
        for (let words = 0; words < 200 && !found; words += 1) {
          draft += `${draft ? ' ' : ''}${'synthetic'.slice(0, 2 + Math.floor(random() * 8))}`;
          const full = heightWith('hidden', draft);
          if (full > 250) break;
          if (full >= 72 && heightWith('auto', draft) > full) found = { draft, height: full };
        }
      }
      node.value = '';
      node.style.height = height;
      node.style.overflowY = overflowY;
      return found;
    });
    if (!boundary) throw new Error('No draft rewraps under the scrollbar; the scenario would not exercise the measurement.');
    await input.fill(boundary.draft);
    await browserExpect(input).toHaveCSS('height', `${boundary.height}px`);
    expect(await input.evaluate((node: HTMLElement) => node.offsetWidth - node.clientWidth)).toBe(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('typing in a tall field leaves a scrolled dialog where it was', async () => {
  await withVisibleScrollbars('content-sized-dialog-scroll', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.goto(integration.garcon.baseUrl);
    await collapseCanonicalFilesWindow(page);
    await clickWorkspaceWindowAddAction(page, 'Open Tickets');
    await page.setViewportSize({ width: 390, height: 520 });
    await page.getByRole('button', { name: 'New ticket', exact: true }).click();
    const input = page.getByRole('dialog').getByLabel('Description', { exact: true });
    await input.fill(Array.from({ length: 9 }, (_, i) => `Synthetic description line ${i + 1}`).join('\n'));
    await browserExpect(input).toHaveCSS('height', '196px');
    const scroller = (scrollToEnd: boolean) => input.evaluate((node: HTMLTextAreaElement, scrollToEnd) => {
      let ancestor = node.parentElement;
      while (ancestor && !(/auto|scroll/.test(getComputedStyle(ancestor).overflowY) && ancestor.scrollHeight > ancestor.clientHeight)) ancestor = ancestor.parentElement;
      if (!ancestor) throw new Error('The dialog does not scroll at this viewport.');
      if (scrollToEnd) ancestor.scrollTop = ancestor.scrollHeight;
      const bounds = ancestor.getBoundingClientRect();
      const field = node.getBoundingClientRect();
      return { top: ancestor.scrollTop, caretLineVisible: field.bottom - 28 >= bounds.top && field.bottom <= bounds.bottom };
    }, scrollToEnd);
    const scrolled = await scroller(true);
    expect(scrolled.top).toBeGreaterThan(0);
    expect(scrolled.caretLineVisible).toBe(true);
    await input.focus();
    await input.evaluate((node: HTMLTextAreaElement) => node.setSelectionRange(node.value.length, node.value.length));
    for (const key of ['a', 'b', 'c']) {
      await page.keyboard.type(key);
      await browserExpect(input).toHaveValue(new RegExp(`${key}$`));
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      expect((await scroller(false)).top).toBe(scrolled.top);
    }
    assertNoBrowserErrors();
  });
}, 180_000);

test('measurement does not add a line when its reserved space makes a fitting parent scroll', async () => {
  await withVisibleScrollbars('content-sized-parent-scrollbar', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.goto(integration.garcon.baseUrl);
    await collapseCanonicalFilesWindow(page);
    await clickWorkspaceWindowAddAction(page, 'Open Tickets');
    await page.getByRole('button', { name: 'New ticket', exact: true }).click();
    const input = page.getByRole('dialog').getByLabel('Description', { exact: true });
    await browserExpect(input).toHaveCSS('height', '76px');
    const boundary = await input.evaluate((node: HTMLTextAreaElement) => {
      const dialog = document.createElement('div');
      dialog.dataset.measurementScroller = '';
      dialog.style.cssText = 'width:320px; max-height:400px; overflow-y:auto';
      const preceding = document.createElement('div');
      preceding.style.height = '285px';
      node.before(dialog);
      dialog.append(preceding, node);
      const { height, overflowY, marginBottom } = node.style;
      const styles = getComputedStyle(node);
      const borders = parseFloat(styles.borderTopWidth) + parseFloat(styles.borderBottomWidth);
      const restingHeight = node.offsetHeight;
      let found: { draft: string; height: number } | null = null;
      node.style.height = 'auto';
      node.style.overflowY = 'hidden';
      for (let seed = 1; seed <= 40 && !found; seed += 1) {
        let randomValue = seed;
        let draft = '';
        for (let words = 0; words < 120 && !found; words += 1) {
          randomValue = (randomValue * 1103515245 + 12345) % 2147483648;
          draft += `${draft ? ' ' : ''}${'synthetic'.slice(0, 2 + Math.floor(randomValue / 2147483648 * 8))}`;
          node.value = draft;
          node.style.marginBottom = marginBottom;
          dialog.style.overflowY = 'hidden';
          const full = node.scrollHeight + borders;
          if (full > restingHeight) break;
          node.style.marginBottom = `calc(${styles.marginBottom} + ${restingHeight}px)`;
          dialog.style.overflowY = 'auto';
          if (node.scrollHeight + borders > full) found = { draft, height: full };
        }
      }
      node.value = '';
      node.style.height = height;
      node.style.overflowY = overflowY;
      node.style.marginBottom = marginBottom;
      dialog.style.overflowY = 'auto';
      return found;
    });
    if (!boundary) throw new Error('No draft rewraps under the parent scrollbar; the scenario would not exercise the measurement.');
    const dialog = page.locator('[data-measurement-scroller]');
    await browserExpect(dialog).toHaveCSS('overflow-y', 'auto');
    expect(await dialog.evaluate(node => node.scrollHeight <= node.clientHeight)).toBe(true);
    await input.fill(boundary.draft);
    await browserExpect(input).toHaveCSS('height', `${boundary.height}px`);
    expect(await dialog.evaluate(node => node.scrollHeight <= node.clientHeight)).toBe(true);
    assertNoBrowserErrors();
  });
}, 180_000);
