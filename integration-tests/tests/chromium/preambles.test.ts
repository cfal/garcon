import { describe, expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import en from '../../../web/messages/en.json';
import es from '../../../web/messages/es.json';
import ja from '../../../web/messages/ja.json';
import vi from '../../../web/messages/vi.json';
import zhCN from '../../../web/messages/zh-CN.json';
import zhTW from '../../../web/messages/zh-TW.json';
import { Buffer } from 'node:buffer';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { Locator, Page } from 'playwright';
import type { CompleteChatHistoryResponse } from '../../../contract/chat-view.js';
import type {
  PreambleDefinitionInput,
  PreamblesMutationResponse,
  PreamblesSnapshot,
} from '../../../contract/preambles.js';
import { type ChromiumFixture, withChromiumFixture } from '../../support/chromium-fixture.js';
import { openPreambles, setViewport, waitForDialogAnimations, type ViewportScenario } from '../../support/preamble-dialog.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { Deferred, withTimeout } from '../../support/deferred.js';

type PreambleBrowserScope = typeof globalThis & {
  __preambleComposer?: HTMLTextAreaElement;
};

const viewportScenarios: readonly ViewportScenario[] = [
  { name: 'desktop', width: 1_440, height: 900, touch: false },
  { name: 'wide mobile', width: 700, height: 800, touch: true },
  { name: 'mobile portrait', width: 390, height: 844, touch: true },
  { name: 'mobile keyboard', width: 390, height: 390, touch: true },
  { name: 'narrow mobile', width: 320, height: 568, touch: true },
];

const preambles = [
  {
    title: 'Repository conventions for narrow workspaces',
    content: 'SYNTHETIC_CHROMIUM_PREAMBLE_BODY_ONE',
  },
  {
    title: 'Security and privacy constraints',
    content: 'SYNTHETIC_CHROMIUM_PREAMBLE_BODY_TWO',
  },
  {
    title: 'Verification requirements',
    content: 'SYNTHETIC_CHROMIUM_PREAMBLE_BODY_THREE',
  },
  {
    title: 'Release checklist',
    content: 'SYNTHETIC_CHROMIUM_PREAMBLE_BODY_FOUR',
  },
] as const;

async function dialogLayout(dialog: Locator, fieldNames: readonly string[] = []) {
  return dialog.evaluate((element, names) => {
    const root = element as HTMLElement;
    const body = root.querySelector<HTMLElement>('[data-table-body="preambles-scroll-body"], [data-slot="preambles-scroll-body"]');
    if (!body) throw new Error('Missing scrollable dialog body.');
    const rect = root.getBoundingClientRect();
    const fieldFontSizes = Object.fromEntries(
      names.map((name) => {
        const field = [
          ...root.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>('input, textarea'),
        ].find(
          (candidate) =>
            candidate.getAttribute('aria-label') === name ||
            candidate.labels?.[0]?.textContent?.trim() === name,
        );
        if (!field) throw new Error(`Missing dialog field: ${name}`);
        return [name, getComputedStyle(field).fontSize];
      }),
    );
    return {
      rect: {
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        left: rect.left,
        width: rect.width,
        height: rect.height,
      },
      bodyClientHeight: body.clientHeight,
      bodyScrollHeight: body.scrollHeight,
      bodyOverflowY: getComputedStyle(body).overflowY,
      dialogOverflow: getComputedStyle(root).overflow,
      documentOverflow: document.documentElement.scrollWidth - innerWidth,
      fieldFontSizes,
    };
  }, fieldNames);
}

function expectContainedDialog(
  layout: Awaited<ReturnType<typeof dialogLayout>>,
  scenario: ViewportScenario,
): void {
  expect(layout.rect.top).toBeGreaterThanOrEqual(-1);
  expect(layout.rect.left).toBeGreaterThanOrEqual(-1);
  expect(layout.rect.right).toBeLessThanOrEqual(scenario.width + 1);
  expect(layout.rect.bottom).toBeLessThanOrEqual(scenario.height + 1);
  expect(['auto', 'scroll']).toContain(layout.bodyOverflowY);
  expect(layout.dialogOverflow).toBe('hidden');
  expect(layout.documentOverflow).toBeLessThanOrEqual(1);
}

async function expectFocusWithin(page: Page, container: Locator): Promise<void> {
  const element = await container.elementHandle();
  if (!element) throw new Error('Missing focus container.');
  await page.waitForFunction(
    (target) => target instanceof HTMLElement && target.contains(document.activeElement),
    element,
  );
}

async function expectFocused(page: Page, target: Locator): Promise<void> {
  const element = await target.elementHandle();
  if (!element) throw new Error('Missing focus target.');
  await page.waitForFunction((candidate) => document.activeElement === candidate, element);
}

async function createGlobalPreambles(fixture: ChromiumFixture): Promise<void> {
  let snapshot = await fixture.integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
  for (const preamble of preambles) {
    const definition: PreambleDefinitionInput = {
      enabled: true,
      title: preamble.title,
      content: preamble.content,
      scope: { type: 'global' },
    };
    const response = await fixture.integration.client.post<PreamblesMutationResponse>(
      '/api/v1/preambles',
      { expectedRevision: snapshot.revision, preamble: definition },
    );
    snapshot = response.snapshot;
  }
}

async function newChatPreambleSummaryLayout(summary: Locator) {
  return summary.evaluate((element) => {
    const row = element as HTMLElement;
    const content = row.querySelector<HTMLElement>('[data-slot="new-chat-preambles-content"]');
    if (!content) throw new Error('Missing New Chat preamble summary content.');
    const isVisible = (candidate: Element) => getComputedStyle(candidate).display !== 'none';
    const visiblePills = [
      ...row.querySelectorAll<HTMLElement>('[data-slot="new-chat-preamble-pill"]'),
    ]
      .filter(isVisible)
      .map((pill) => pill.textContent?.trim());
    const visibleOverflow = [
      ...row.querySelectorAll<HTMLElement>(
        '[data-slot="new-chat-preambles-overflow-narrow"], [data-slot="new-chat-preambles-overflow-wide"]',
      ),
    ]
      .filter(isVisible)
      .map((indicator) => indicator.textContent?.trim());
    const rowRect = row.getBoundingClientRect();
    const visibleChildrenContained = [...row.children].filter(isVisible).every((child) => {
      const rect = child.getBoundingClientRect();
      return rect.top >= rowRect.top - 1 && rect.bottom <= rowRect.bottom + 1;
    });
    return {
      height: rowRect.height,
      overflow: row.scrollWidth - row.clientWidth,
      contentOverflow: content.scrollWidth - content.clientWidth,
      flexWrap: getComputedStyle(content).flexWrap,
      whiteSpace: getComputedStyle(content).whiteSpace,
      visiblePills,
      visibleOverflow,
      visibleChildrenContained,
    };
  });
}

async function completeChat(
  fixture: ChromiumFixture,
  chatId: string,
  content: string,
): Promise<void> {
  const started = await fixture.integration.client.startDirectChat({
    chatId,
    content,
    projectPath: fixture.integration.dirs.project,
    agent: fixture.integration.directAgents.openAi,
  });
  expect((await fixture.integration.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe(
    'agent-run-finished',
  );
}

describe('Chromium preambles', () => {
  test('keeps the New Chat preamble summary on one stable row', async () => {
    await withChromiumFixture('new-chat-preamble-summary-layout', async (fixture, markPhase) => {
      await createGlobalPreambles(fixture);
      const previewRequested = new Deferred<void>();
      const releasePreview = new Deferred<void>();
      await fixture.page.route('**/api/v1/preambles/selection-preview', async (route) => {
        previewRequested.resolve(undefined);
        await releasePreview.promise;
        await route.continue();
      });

      try {
        const cdp = await fixture.context.newCDPSession(fixture.page);
        const desktop = viewportScenarios[0];
        const narrow = viewportScenarios.at(-1);
        if (!desktop || !narrow) throw new Error('Missing preamble summary viewport scenarios.');

        markPhase('measuring the loading summary');
        await setViewport(fixture.page, cdp, desktop);
        const response = await fixture.page.goto(fixture.integration.garcon.baseUrl);
        if (!response?.ok()) {
          throw new Error(`SPA navigation failed with ${String(response?.status())}.`);
        }
        await fixture.page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
        const dialog = fixture.page.locator('[role="dialog"]').filter({
          has: fixture.page.getByPlaceholder('How can I help you today?'),
        });
        const summary = dialog.locator('[data-slot="new-chat-preambles-row"]');
        await summary.waitFor();
        await withTimeout(
          previewRequested.promise,
          20_000,
          () => 'Timed out waiting for the New Chat preamble preview request.',
        );
        await summary.getByText('Loading automatic snippets…', { exact: true }).waitFor();
        const loadingLayout = await newChatPreambleSummaryLayout(summary);
        expect(loadingLayout.height).toBe(44);
        expect(loadingLayout.visibleChildrenContained).toBeTrue();

        markPhase('measuring the resolved desktop summary');
        releasePreview.resolve(undefined);
        await summary.locator('[data-slot="new-chat-preamble-pill"]').first().waitFor();
        const desktopLayout = await newChatPreambleSummaryLayout(summary);
        expect(desktopLayout).toMatchObject({
          height: loadingLayout.height,
          flexWrap: 'nowrap',
          whiteSpace: 'nowrap',
          visiblePills: preambles.slice(0, 3).map((preamble) => preamble.title),
          visibleOverflow: ['+1'],
          visibleChildrenContained: true,
        });
        expect(desktopLayout.overflow).toBeLessThanOrEqual(1);
        expect(desktopLayout.contentOverflow).toBeLessThanOrEqual(1);

        const summaryComposerGap = await dialog.evaluate((element) => {
          const summary = element.querySelector<HTMLElement>(
            '[data-slot="new-chat-preambles-row"]',
          );
          const composer = element.querySelector<HTMLElement>('[data-slot="new-chat-composer"]');
          if (!summary || !composer) throw new Error('Missing New Chat spacing targets.');
          return composer.getBoundingClientRect().top - summary.getBoundingClientRect().bottom;
        });
        expect(summaryComposerGap).toBe(12);

        await dialog.locator('input[type="file"]').setInputFiles({
          name: 'spacing.png',
          mimeType: 'image/png',
          buffer: Buffer.from('synthetic image'),
        });
        await dialog.getByRole('button', { name: 'Remove attachment spacing.png' }).waitFor();
        const composerAttachmentGap = await dialog.evaluate((element) => {
          const composer = element.querySelector<HTMLElement>('[data-slot="new-chat-composer"]');
          const attachments = element.querySelector<HTMLElement>(
            '[data-slot="composer-attachments"]',
          );
          if (!composer || !attachments)
            throw new Error('Missing New Chat attachment spacing targets.');
          return attachments.getBoundingClientRect().top - composer.getBoundingClientRect().bottom;
        });
        expect(composerAttachmentGap).toBe(24);

        markPhase('measuring the resolved compact desktop summary');
        const compactDesktop: ViewportScenario = {
          name: 'compact desktop',
          width: 641,
          height: 800,
          touch: false,
        };
        await setViewport(fixture.page, cdp, compactDesktop);
        await fixture.page.waitForFunction(() => matchMedia('(min-width: 640px)').matches);
        const compactLayout = await newChatPreambleSummaryLayout(summary);
        expect(compactLayout).toMatchObject({
          height: loadingLayout.height,
          flexWrap: 'nowrap',
          whiteSpace: 'nowrap',
          visiblePills: preambles.slice(0, 3).map((preamble) => preamble.title),
          visibleOverflow: ['+1'],
          visibleChildrenContained: true,
        });
        expect(compactLayout.overflow).toBeLessThanOrEqual(1);
        expect(compactLayout.contentOverflow).toBeLessThanOrEqual(1);

        markPhase('measuring the resolved narrow summary');
        await setViewport(fixture.page, cdp, narrow);
        await fixture.page.waitForFunction(() => matchMedia('(max-width: 639px)').matches);
        const narrowLayout = await newChatPreambleSummaryLayout(summary);
        expect(narrowLayout).toMatchObject({
          height: loadingLayout.height,
          flexWrap: 'nowrap',
          whiteSpace: 'nowrap',
          visiblePills: [preambles[0].title],
          visibleOverflow: ['+3'],
          visibleChildrenContained: true,
        });
        expect(narrowLayout.overflow).toBeLessThanOrEqual(1);
        expect(narrowLayout.contentOverflow).toBeLessThanOrEqual(1);
        fixture.assertNoBrowserErrors();
      } finally {
        releasePreview.resolve(undefined);
      }
    });
  });

  test('keeps typing after Ctrl+S and preserves the editor across tabs', async () => {
    await withChromiumFixture('preamble-save-focus', async ({ page, integration }) => {
      const { dialog, trigger } = await openPreambles(page, integration.garcon.baseUrl);
      await dialog.getByRole('button', { name: 'New', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Text snippet' }).click();
      await page.getByRole('textbox', { name: 'Title' }).fill('Draft');
      const content = page.locator('.cm-content');
      await content.click();
      await page.keyboard.insertText('one');
      const release = new Deferred<void>();
      await page.route('**/api/v1/preambles', async route => {
        await release.promise;
        await route.continue();
      }, { times: 1 });
      const pending = page.waitForRequest('**/api/v1/preambles');
      try {
        await page.keyboard.press('Control+s');
        expect((await pending).postDataJSON().preamble.content).toBe('one');
        await page.keyboard.insertText('two');
        expect(await content.textContent()).toBe('onetwo');
      } finally {
        release.resolve(undefined);
      }
      await page.getByRole('heading', { name: 'Edit text or script snippet' }).waitFor();
      await page.getByText('Unsaved changes', { exact: true }).waitFor();
      expect(await content.textContent()).toBe('onetwo');
      await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
      await page.evaluate(() => navigator.clipboard.writeText('\nline'.repeat(140)));
      await page.keyboard.press('Control+v');
      await page.waitForFunction(() => document.querySelector('.cm-content')?.textContent?.includes('line'));
      await page.keyboard.press('ArrowLeft');
      const scroll = page.locator('.cm-scroller');
      await page.waitForFunction(() => (document.querySelector('.cm-scroller')?.scrollTop ?? 0) > 0);
      const top = await scroll.evaluate(el => el.scrollTop);
      await page.getByRole('tab', { name: 'Settings' }).click();
      await page.getByRole('tab', { name: 'Text' }).click();
      expect(Math.abs(await scroll.evaluate(el => el.scrollTop) - top)).toBeLessThanOrEqual(1);
      await page.getByRole('button', { name: 'Insert variable' }).click();
      await page.getByRole('menuitem', { name: '{{chat_id}}' }).click();
      await content.focus();
      expect(await content.textContent()).toContain('lin{{chat_id}}e');
      await page.keyboard.press('Control+z');
      expect(await content.textContent()).not.toContain('lin{{chat_id}}e');
      await page.keyboard.press('Control+z');
      expect(await content.textContent()).toBe('onetwo');
      await page.keyboard.press('Control+a');
      await page.keyboard.insertText('one');
      await page.getByText('Saved', { exact: true }).waitFor();
      await page.getByRole('button', { name: 'Back to snippets' }).click();
      await dialog.getByRole('button', { name: 'New', exact: true }).click();
      const picking = page.waitForEvent('filechooser');
      await page.getByRole('menuitem', { name: 'Import' }).click();
      await (await picking).setFiles({
        name: 'team.py', mimeType: 'text/x-python',
        buffer: Buffer.from('# team\r\npreamble(name="Team", groups={"default":{"guidance":"Hello"}})\n'),
      });
      await page.getByText('No problems', { exact: true }).waitFor();
      expect(await page.getByRole('textbox', { name: 'Title' }).inputValue()).toBe('team');
      expect(await page.getByRole('textbox', { name: 'Script snippet' }).isEditable()).toBeTrue();
      await page.keyboard.press('Escape');
      await page.getByRole('button', { name: 'Discard', exact: true }).click();
      await expectFocused(page, trigger);
    });
  });

  test('truncates long previews and shows only populated footers on a tablet', async () => {
    await withChromiumFixture('preambles-tablet', async ({ page, context, integration }) => {
      const cdp = await context.newCDPSession(page);
      await setViewport(page, cdp, { name: 'tablet', width: 820, height: 1180, touch: true });
      const { revision } = await integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const content = 'Write down what is done, what is open and what I should know about this project.';
      await integration.client.post('/api/v1/preambles', {
        expectedRevision: revision,
        preamble: { title: 'Hand over', content, enabled: false, scope: { type: 'global' } },
      });
      const { dialog } = await openPreambles(page, integration.garcon.baseUrl);
      const edit = dialog.getByRole('button', { name: 'Edit Hand over' });
      const preview = edit.getByText(content, { exact: true }).filter({ visible: true });
      const ellipsis = await preview.evaluate((element) => {
        const line = getComputedStyle(element).display === 'inline' ? element.parentElement! : element;
        return line.scrollWidth > line.clientWidth && getComputedStyle(line).textOverflow === 'ellipsis';
      });
      const count = await dialog.locator('footer').innerText();
      await edit.click();
      await page.getByRole('tab', { name: 'Settings' }).click();
      await page.getByRole('textbox', { name: 'Alias' }).waitFor();
      const emptyFooter = await page.locator('[role="dialog"] footer:visible').count();
      expect({ ellipsis, count: /Snippets ·\s+\d+/.test(count), emptyFooter })
        .toEqual({ ellipsis: true, count: true, emptyFooter: 0 });
    });
  });

  test('keeps both preamble screens usable and restores focus across desktop and touch layouts', async () => {
    for (const scenario of viewportScenarios) {
      const fixtureName = `preambles-dialog-layout-focus-${scenario.name.replaceAll(' ', '-')}`;
      await withChromiumFixture(fixtureName, async (fixture, markPhase) => {
        await mkdir(join(fixture.integration.dirs.project, 'nested-directory'));
        const cdp = await fixture.context.newCDPSession(fixture.page);
        markPhase(`checking ${scenario.name} preamble dialogs`);
        await setViewport(fixture.page, cdp, scenario);
        const { trigger, dialog: manager } = await openPreambles(
          fixture.page,
          fixture.integration.garcon.baseUrl,
        );
        const managerLayout = await dialogLayout(manager);
        expectContainedDialog(managerLayout, scenario);
        await expectFocusWithin(fixture.page, manager);
        await fixture.page.keyboard.press('Shift+Tab');
        await expectFocusWithin(fixture.page, manager);
        if (scenario.width < 640) {
          expect(managerLayout.rect.width).toBeGreaterThanOrEqual(scenario.width - 1);
          expect(managerLayout.rect.height).toBeGreaterThanOrEqual(scenario.height - 1);
          expect(await manager.getByRole('button', { name: 'Maximize dialog' }).isVisible()).toBeFalse();
        } else {
          await manager.getByRole('button', { name: 'Maximize dialog' }).click();
          expect((await dialogLayout(manager)).rect.width).toBeGreaterThanOrEqual(scenario.width - 1);
        }
        const addPreamble = manager.getByRole('button', { name: 'New', exact: true });
        await addPreamble.click();
        await fixture.page.getByRole('menuitem', { name: 'Text snippet' }).click();
        const form = fixture.page.getByRole('dialog', {
          name: 'New text or script snippet',
          exact: true,
        });
        await form.waitFor();
        await waitForDialogAnimations(form);
        await expectFocusWithin(fixture.page, form);

        const title = form.getByRole('textbox', { name: 'Title', exact: true });
        const content = form.locator('.cm-content');
        await title.fill('Chromium layout preamble');
        await content.click();
        if (scenario.touch) expect(await content.evaluate(el => getComputedStyle(el).fontSize)).toBe('16px');
        await fixture.page.keyboard.insertText('Preamble instructions {{arguments}}');
        const settings = form.getByRole('tab', { name: 'Settings' });
        await settings.click();
        await form.getByRole('textbox', { name: 'Alias' }).fill('review');
        await form.getByRole('textbox', { name: 'Default arguments' }).fill('staged changes');
        await form.getByRole('switch', { name: 'Automatic in new chats' }).click();
        const formLayout = await dialogLayout(form, ['Title']);
        expectContainedDialog(formLayout, scenario);
        if (scenario.name === 'mobile keyboard') {
          expect(formLayout.bodyScrollHeight).toBeGreaterThan(formLayout.bodyClientHeight);
        }
        expect(formLayout.fieldFontSizes.Title).toBe(scenario.touch ? '16px' : '14px');
        expect(formLayout.rect.width).toBeGreaterThanOrEqual(scenario.width - 1);
        if (scenario.width >= 640) await form.getByRole('button', { name: 'Restore dialog' }).click();
        await form.getByRole('tab', { name: 'Text' }).click();
        expect(await content.textContent()).toContain('Preamble instructions');
        await content.focus();
        await fixture.page.keyboard.press('Control+f');
        await form.locator('.cm-panel').first().waitFor();
        await fixture.page.keyboard.press('Escape');
        await form.locator('.cm-panel').first().waitFor({ state: 'hidden' });
        await settings.click();
        await form.getByRole('radio', { name: /Only in these folders/ }).click();
        const addPath = form.getByRole('button', { name: 'Add folder' });
        await addPath.click();
        const directoryBrowser = fixture.page.locator('[data-slot="directory-browser"]');
        await directoryBrowser.waitFor();
        if (scenario.touch) {
          await expectFocusWithin(fixture.page, directoryBrowser);
          const directoryEntry = directoryBrowser.getByRole('list').locator('button').first();
          const directoryEntryElement = await directoryEntry.elementHandle();
          if (!directoryEntryElement) throw new Error('Missing directory entry.');
          await directoryEntry.focus();
          await directoryEntry.click();
          await fixture.page.waitForFunction(
            (element) => element instanceof HTMLElement && !element.isConnected,
            directoryEntryElement,
          );
          await expectFocusWithin(fixture.page, directoryBrowser);
          await fixture.page.keyboard.press('Shift+Tab');
          await expectFocusWithin(fixture.page, directoryBrowser);
          await fixture.page.keyboard.press('Tab');
          await expectFocusWithin(fixture.page, directoryBrowser);
          const bounds = await directoryBrowser.boundingBox();
          expect(bounds).not.toBeNull();
          expect(bounds?.width).toBeGreaterThanOrEqual(scenario.width - 1);
          expect(bounds?.height).toBeGreaterThanOrEqual(scenario.height - 1);
          await directoryBrowser.getByRole('button', { name: 'Cancel' }).click();
        } else {
          await expectFocused(fixture.page, addPath);
          expect(
            await fixture.page.locator('[data-slot="directory-browser-dismiss"]').count(),
          ).toBe(1);
          await fixture.page
            .locator('[data-slot="directory-browser-dismiss"]')
            .evaluate((element) => (element as HTMLButtonElement).click());
        }
        await directoryBrowser.waitFor({ state: 'detached' });
        await expectFocused(fixture.page, addPath);

        const projectPathLayout = await dialogLayout(form, ['Project path']);
        expect(projectPathLayout.fieldFontSizes['Project path']).toBe(
          scenario.touch ? '16px' : '14px',
        );
        await fixture.page.keyboard.press('Escape');
        const discard = fixture.page.getByRole('dialog', { name: 'Discard unsaved changes?' });
        await discard.getByRole('button', { name: 'Keep editing' }).click();
        await form.getByRole('button', { name: 'Back to snippets' }).click();
        await discard.getByRole('button', { name: 'Discard', exact: true }).click();
        await form.waitFor({ state: 'detached' });
        await expectFocused(fixture.page, addPreamble);

        await manager.getByRole('button', { name: 'Close', exact: true }).click();
        await manager.waitFor({ state: 'detached' });
        await expectFocused(fixture.page, trigger);
        fixture.assertNoBrowserErrors();
      });
    }
  });

  test('restores built-in preambles at desktop and phone widths', async () => {
    await withChromiumFixture('restore-built-in-preambles', async (fixture, markPhase) => {
      const cdp = await fixture.context.newCDPSession(fixture.page);
      for (const scenario of [viewportScenarios[0], viewportScenarios[2]]) {
        if (!scenario) throw new Error('Missing restore viewport scenario.');
        markPhase(`restoring built-ins at ${scenario.name}`);
        const catalog = await fixture.integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
        const deleted = catalog.preambles.find(({ title }) => title === 'garcon-captain');
        const edited = catalog.preambles.find(({ title }) => title === 'garcon-agent');
        if (!deleted || !edited?.script) throw new Error('Missing shipped restore fixtures.');
        const removed = await fixture.integration.client.delete<PreamblesMutationResponse>(
          '/api/v1/preambles',
          { expectedRevision: catalog.revision, id: deleted.id },
        );
        const updated = await fixture.integration.client.put<PreamblesMutationResponse>('/api/v1/preambles', {
          expectedRevision: removed.snapshot.revision,
          id: edited.id,
          preamble: {
            enabled: edited.enabled,
            title: 'Custom browser edit',
            content: '',
            script: edited.script,
            scope: edited.scope,
            agentIds: edited.agentIds,
            tagFilter: edited.tagFilter,
          },
        });
        await setViewport(fixture.page, cdp, scenario);
        const { dialog: manager } = await openPreambles(fixture.page, fixture.integration.garcon.baseUrl);
        const custom = manager.getByRole('button', { name: 'Edit Custom browser edit' });
        await custom.waitFor();
        const customTitle = await custom.boundingBox();
        const firstBuiltInBox = await manager.locator('[data-slot="preamble-built-in-pill"]').first().boundingBox();
        if (!customTitle || !firstBuiltInBox) throw new Error('Missing library rows or title.');
        expect(customTitle.y).toBeLessThan(firstBuiltInBox.y);
        expect(await manager.locator('[data-table-body="preambles-scroll-body"] h3').count()).toBe(0);
        await manager.getByRole('button', { name: scenario.touch ? 'Restore built-in' : 'Restore built-in snippets' }).click();
        const restore = fixture.page.getByRole('dialog', {
          name: 'Restore built-in snippets', exact: true,
        });
        await restore.waitFor();
        await waitForDialogAnimations(restore);
        const boxes = await restore.getByRole('checkbox').evaluateAll(
          (inputs) => inputs.map((input) => (input as HTMLInputElement).checked),
        );
        expect(boxes).toEqual([true, false]);
        await restore.getByRole('checkbox').nth(1).click();
        const bounds = await restore.evaluate((element) => {
          const rect = element.getBoundingClientRect();
          return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom };
        });
        const request = fixture.page.waitForRequest(
          (candidate) => new URL(candidate.url()).pathname === '/api/v1/preambles/restore',
        );
        await restore.getByRole('button', { name: 'Restore selected' }).click();
        expect((await request).postDataJSON()).toEqual({
          expectedRevision: updated.snapshot.revision,
          ids: [deleted.id, edited.id],
        });
        await restore.waitFor({ state: 'detached' });
        await manager.getByText('garcon-agent', { exact: true }).waitFor();
        expect(await manager.locator('[data-table-body="preambles-scroll-body"] h3').count()).toBe(0);
        expect(await manager.locator('[data-slot="preamble-built-in-pill"]').count()).toBe(await manager.locator('[data-slot="preamble-row"]').count());
        expect(await manager.getByRole('button', { name: scenario.touch ? 'Restore built-in' : 'Restore built-in snippets' }).isDisabled()).toBeTrue();
        expect(bounds.left).toBeGreaterThanOrEqual(-1);
        expect(bounds.top).toBeGreaterThanOrEqual(-1);
        expect(bounds.right).toBeLessThanOrEqual(scenario.width + 1);
        expect(bounds.bottom).toBeLessThanOrEqual(scenario.height + 1);
        expect(await fixture.page.evaluate(() => document.documentElement.scrollWidth - innerWidth))
          .toBeLessThanOrEqual(1);
      }
    });
  });

  test('preserves the active composer during a background application and wraps the notice narrowly', async () => {
    await withChromiumFixture('preambles-background-application', async (fixture, markPhase) => {
      await fixture.context.addInitScript(seedLocalSettings, { combineToolUseMessages: false });
      await createGlobalPreambles(fixture);
      const controlChatId = fixture.integration.newChatId();
      const controlPrompt = Array.from(
        { length: 80 },
        (_, index) => `Chromium control transcript paragraph ${String(index + 1)}.`,
      ).join('\n\n');
      await completeChat(fixture, controlChatId, controlPrompt);

      markPhase('opening the control chat');
      await fixture.page.goto(
        `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(controlChatId)}`,
      );
      const feed = fixture.page.locator('[data-chat-scroll-viewport]');
      await feed.waitFor();
      const composer = fixture.page.locator('textarea[placeholder="Reply..."]:visible');
      await composer.fill('preserved draft');
      await composer.focus();
      await composer.evaluate((element) => {
        (globalThis as PreambleBrowserScope).__preambleComposer = element as HTMLTextAreaElement;
      });
      await feed.evaluate(async (element) => {
        const scrollViewport = element as HTMLElement;
        const maximum = scrollViewport.scrollHeight - scrollViewport.clientHeight;
        if (maximum < 100) throw new Error('Control transcript does not produce a scroll range.');
        scrollViewport.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1 }));
        scrollViewport.scrollTop = maximum / 2;
        scrollViewport.dispatchEvent(new Event('scroll', { bubbles: true }));
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      });
      const activeLayout = await fixture.page.evaluate(() => {
        const scope = globalThis as PreambleBrowserScope;
        const composerElement = scope.__preambleComposer;
        const activeFeed = document.querySelector<HTMLElement>('[data-chat-scroll-viewport]');
        if (!composerElement || !activeFeed) throw new Error('Missing active chat elements.');
        const rect = composerElement.getBoundingClientRect();
        return {
          composerRect: {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
          },
          feedScrollTop: activeFeed.scrollTop,
        };
      });
      expect(activeLayout.feedScrollTop).toBeGreaterThan(0);

      const targetPrompt = 'chromium preamble background prompt';
      const targetChatId = fixture.integration.newChatId();
      const held = fixture.integration.fakeProviders.openAi.holdNext({
        model: fixture.integration.directAgents.openAi.provider.model,
      });
      let turnId: string | undefined;
      let heldReleased = false;
      try {
        markPhase('appending the background preamble application');
        const startedPromise = fixture.integration.client.startDirectChat({
          chatId: targetChatId,
          content: targetPrompt,
          projectPath: fixture.integration.dirs.project,
          agent: fixture.integration.directAgents.openAi,
        });
        await held.received;
        const started = await startedPromise;
        turnId = started.turnId;
        const targetRow = fixture.page.locator(`[data-sidebar-virtual-row="${targetChatId}"]`);
        const processingIndicator = targetRow.getByTitle('Chat is processing');
        await processingIndicator.waitFor();
        held.releaseText('chromium preamble background response');
        heldReleased = true;
        expect(
          (await fixture.integration.client.waitForTurnTerminal(targetChatId, turnId)).type,
        ).toBe('agent-run-finished');
        await processingIndicator.waitFor({ state: 'detached' });

        expect(
          await fixture.page.evaluate((expectedLayout) => {
            const scope = globalThis as PreambleBrowserScope;
            const composerElement = scope.__preambleComposer;
            const activeFeed = document.querySelector<HTMLElement>('[data-chat-scroll-viewport]');
            if (!composerElement || !activeFeed) return false;
            const rect = composerElement.getBoundingClientRect();
            return (
              document.activeElement === composerElement &&
              composerElement.isConnected &&
              composerElement.value === 'preserved draft' &&
              Math.abs(rect.x - expectedLayout.composerRect.x) <= 1 &&
              Math.abs(rect.y - expectedLayout.composerRect.y) <= 1 &&
              Math.abs(rect.width - expectedLayout.composerRect.width) <= 1 &&
              Math.abs(rect.height - expectedLayout.composerRect.height) <= 1 &&
              Math.abs(activeFeed.scrollTop - expectedLayout.feedScrollTop) <= 1
            );
          }, activeLayout),
        ).toBeTrue();

        markPhase('opening and measuring the applied target');
        const targetPage = await fixture.integration.client.get<CompleteChatHistoryResponse>(
          `/api/v1/chats/messages?chatId=${encodeURIComponent(targetChatId)}&limit=50`,
        );
        const targetHistoryResponse = new Deferred<void>();
        let targetHistoryRequestCount = 0;
        await fixture.page.route('**/api/v1/chats/messages?**', async (route) => {
          const url = new URL(route.request().url());
          if (url.searchParams.get('chatId') === targetChatId) {
            targetHistoryRequestCount += 1;
            await route.fulfill({
              json: {
                ...targetPage,
                messages: [],
                pageOldestOrdinal: 0,
                resendCandidates: [],
              },
            });
            targetHistoryResponse.resolve(undefined);
            return;
          }
          await route.continue();
        });
        await targetRow.locator('button').first().click();
        await fixture.page.waitForURL(new RegExp(`/chat/${targetChatId}$`));
        await withTimeout(
          targetHistoryResponse.promise,
          10_000,
          () => 'Timed out waiting for the empty target-history response.',
        );
        expect(targetHistoryRequestCount).toBeGreaterThan(0);
        const notice = fixture.page
          .locator('[data-chat-message-type="transcript-notice"]')
          .filter({ hasText: 'Sent to the agent' });
        await notice.waitFor();
        const user = fixture.page.locator('[data-chat-message-type="user-message"]').filter({
          hasText: targetPrompt,
        });
        await user.waitFor();
        expect(
          await fixture.page.locator('[data-chat-message-type]').evaluateAll((rows, prompt) => {
            const noticeIndex = rows.findIndex(
              (row) =>
                row.getAttribute('data-chat-message-type') === 'transcript-notice' &&
                row.textContent?.includes('Sent to the agent'),
            );
            const userIndex = rows.findIndex(
              (row) =>
                row.getAttribute('data-chat-message-type') === 'user-message' &&
                row.textContent?.trim() === prompt,
            );
            return noticeIndex >= 0 && userIndex === noticeIndex + 1;
          }, targetPrompt),
        ).toBeTrue();
        expect(
          await notice.locator('[data-slot="preamble-application-title"]').allTextContents(),
        ).toEqual(preambles.map((preamble) => preamble.title));
        for (const preamble of preambles) {
          expect(await fixture.page.getByText(preamble.content, { exact: false }).count()).toBe(0);
        }

        const cdp = await fixture.context.newCDPSession(fixture.page);
        await setViewport(fixture.page, cdp, {
          name: 'narrow application',
          width: 320,
          height: 568,
          touch: true,
        });
        const mobileNotice = fixture.page.locator('.mobile-shell').locator(notice);
        await mobileNotice.scrollIntoViewIfNeeded();
        const noticeLayout = await mobileNotice.evaluate((element) => {
          const root = element as HTMLElement;
          const rootRect = root.getBoundingClientRect();
          const titleRects = [
            ...root.querySelectorAll<HTMLElement>('[data-slot="preamble-application-title"]'),
          ].map((title) => title.getBoundingClientRect());
          return {
            overflow: root.scrollWidth - root.clientWidth,
            titleRows: new Set(titleRects.map((rect) => Math.round(rect.top))).size,
            titlesContained: titleRects.every(
              (rect) => rect.left >= rootRect.left - 1 && rect.right <= rootRect.right + 1,
            ),
            documentOverflow: document.documentElement.scrollWidth - innerWidth,
          };
        });
        expect(noticeLayout.titlesContained).toBeTrue();
        expect(noticeLayout.overflow).toBeLessThanOrEqual(1);
        expect(noticeLayout.titleRows).toBeGreaterThan(1);
        expect(noticeLayout.documentOverflow).toBeLessThanOrEqual(1);
      } finally {
        await fixture.page.unroute('**/api/v1/chats/messages?**').catch(() => undefined);
        if (!heldReleased) held.releaseText('chromium preamble background response');
        if (turnId) {
          await fixture.integration.client
            .waitForTurnTerminal(targetChatId, turnId)
            .catch(() => undefined);
        }
      }
      fixture.assertNoBrowserErrors();
    });
  });

  async function settleLayout(dialog: Locator) {
    await dialog.evaluate(() => new Promise<void>((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
    }));
    await waitForDialogAnimations(dialog);
  }

  test('aligns full rows, widens Alias and Automatic, and supports hover and keyboard scrolling', async () => {
    await withChromiumFixture('library-table-visible-scrollbars', async (fixture) => {
      const { page, integration } = fixture;
      await createGlobalPreambles(fixture);
      const folder = join(integration.dirs.project, 'review-release-folder-name');
      await mkdir(folder, { recursive: true });
      const snap = await integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
      await integration.client.post<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: snap.revision,
        preamble: {
          enabled: true,
          title: 'Wide alias entry',
          snippetShortName: 'review-pull-request',
          content: 'Body for review pull request',
          scope: { type: 'project-paths', rules: [{ projectPath: folder, includeNested: true }] },
        },
      });
      const expectAligned = async (label: string) => {
        const m = await page.evaluate(() => {
          const body = document.querySelector('[data-table-body="preambles-scroll-body"]') as HTMLElement;
          const table = body?.closest('.library-table') as HTMLElement;
          const dialog = body?.closest('[role="dialog"]') as HTMLElement;
          const headRow = table ? (Array.from(table.children).find((el) => el.classList.contains('row')) as HTMLElement) : null;
          const row = body?.querySelector('[data-slot="preamble-row"]') as HTMLElement;
          if (!body || !table || !dialog || !headRow || !row) throw new Error('Missing table parts for alignment check.');
          const dr = dialog.getBoundingClientRect();
          const hr = headRow.getBoundingClientRect();
          const rr = row.getBoundingClientRect();
          const contentLeft = dr.left + dialog.clientLeft;
          const contentRight = contentLeft + dialog.clientWidth;
          const headCells = Array.from(headRow.children).map((el) => el as HTMLElement).filter((el) => el.getBoundingClientRect().width > 0);
          const rowCells = Array.from(row.children).map((el) => el as HTMLElement).filter((el) => el.getBoundingClientRect().width > 0 && !el.classList.contains('sr-only'));
          const date = row.querySelector('time')!;
          const modified = Array.from(headRow.children).find((cell) => cell.textContent === 'Last modified')!;
          const range = document.createRange();
          range.selectNodeContents(modified);
          const dateDelta = Math.abs(date.getBoundingClientRect().left - range.getBoundingClientRect().left);
          return {
            dateVisible: date.getBoundingClientRect().width > 0 && range.getBoundingClientRect().width > 0,
            dateDelta,
            rowDeltaLeft: Math.abs(rr.left - contentLeft),
            rowDeltaRight: Math.abs(rr.right - contentRight),
            headDeltaLeft: Math.abs(hr.left - contentLeft),
            headDeltaRight: Math.abs(hr.right - contentRight),
            nativeScrollbar: body.offsetWidth - body.clientWidth,
            scrollable: body.scrollHeight > body.clientHeight,
            headerCount: headCells.length,
            rowCellCount: rowCells.length,
            colLeftMaxDelta: Math.max(0, ...headCells.map((h, i) => rowCells[i] ? Math.abs(h.getBoundingClientRect().left - rowCells[i]!.getBoundingClientRect().left) : 999)),
            inScrollArea: !!body.closest('[data-slot="scroll-area"]') && body.getAttribute('data-slot') === 'scroll-area-viewport',
          };
        });
        expect(m.dateVisible, label).toBe(label !== 'phone');
        expect(m.dateDelta, label).toBeLessThanOrEqual(1);
        expect(m.rowDeltaLeft, label).toBeLessThanOrEqual(1);
        expect(m.rowDeltaRight, label).toBeLessThanOrEqual(1);
        expect(m.headDeltaLeft, label).toBeLessThanOrEqual(1);
        expect(m.headDeltaRight, label).toBeLessThanOrEqual(1);
        expect(m.nativeScrollbar, label).toBeLessThanOrEqual(1);
        expect(m.scrollable, label).toBe(true);
        expect(m.headerCount, label).toBe(m.rowCellCount);
        expect(m.colLeftMaxDelta, label).toBeLessThanOrEqual(1);
        expect(m.inScrollArea, label).toBe(true);
      };
      await page.setViewportSize({ width: 1440, height: 900 });
      const { dialog: manager } = await openPreambles(page, integration.garcon.baseUrl);
      await manager.locator('[data-slot="preamble-row"]').first().waitFor();
      const row = manager.getByRole('button', { name: 'Edit Wide alias entry', exact: true }).locator('xpath=ancestor::article[1]');
      await row.waitFor();
      const measure = () => row.evaluate((article) => {
        const body = document.querySelector('[data-table-body="preambles-scroll-body"]') as HTMLElement;
        const table = body.closest('.library-table') as HTMLElement;
        const headRow = table.querySelector(':scope > .row') as HTMLElement;
        const box = article.querySelector('span.font-mono') as HTMLElement;
        const boxRect = box.getBoundingClientRect();
        const headSpans = Array.from(headRow.children).map((el) => (el.querySelector('span.truncate') ?? el) as HTMLElement).filter((el) => el.getBoundingClientRect().width > 0);
        const nameBtn = article.querySelector(':scope > button') as HTMLElement;
        const headersFit = headSpans.every((h) => h.scrollWidth <= h.clientWidth + 1);
        return {
          title: box.getAttribute('title'),
          boxFits: box.scrollWidth <= box.clientWidth + 1,
          boxVisible: boxRect.width > 0,
          automaticTrackW: article.querySelector(':scope > div')!.getBoundingClientRect().width,
          aliasTrackW: Math.round((box.parentElement as HTMLElement).getBoundingClientRect().width),
          outerOverflowY: getComputedStyle(box.parentElement as HTMLElement).overflowY,
          headersFit,
          nameW: Math.round(nameBtn.getBoundingClientRect().width),
        };
      });
      const checkWidth = async (width: number, maximize = false) => {
        await page.setViewportSize({ width, height: 680 });
        if (maximize) {
          await manager.getByRole('button', { name: 'Maximize dialog', exact: true }).click();
          await manager.getByRole('button', { name: 'Restore dialog', exact: true }).waitFor();
        }
        await settleLayout(manager);
        await expectAligned(String(width));
        const cells = await measure();
        expect(cells.title).toBe('review-pull-request');
        expect(cells.boxVisible).toBe(true);
        expect(cells.outerOverflowY).toBe('visible');
        expect(cells.headersFit).toBe(true);
        if (width > 820) expect(cells.boxFits).toBe(true);
        return cells;
      };
      await page.setViewportSize({ width: 390, height: 640 });
      await settleLayout(manager);
      await expectAligned('phone');
      const filters = manager.getByRole('radiogroup');
      const lastFilter = filters.locator('label').last();
      await lastFilter.scrollIntoViewIfNeeded();
      const bounds = await lastFilter.boundingBox();
      expect(bounds!.height).toBeGreaterThanOrEqual(44);
      expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(390);
      const narrow = await checkWidth(820);
      expect(narrow.nameW).toBeGreaterThanOrEqual(220);
      const medium = await checkWidth(1100);
      expect(medium.automaticTrackW).toBeGreaterThan(narrow.automaticTrackW);
      const wide = await checkWidth(1440);
      expect(wide.aliasTrackW).toBeGreaterThanOrEqual(220);
      expect(wide.automaticTrackW).toBeGreaterThanOrEqual(250);
      const builtRow = manager.locator('[data-slot="preamble-row"]:has([data-slot="preamble-built-in-pill"])').first();
      await builtRow.scrollIntoViewIfNeeded();
      const sampleHover = () => builtRow.evaluate((row) => {
        const probe = document.createElement('div');
        probe.style.backgroundColor = 'hsl(var(--sidebar-chat-item-hover-bg))';
        document.body.appendChild(probe);
        const expected = getComputedStyle(probe).backgroundColor;
        probe.remove();
        const canvas = document.createElement('canvas');
        canvas.width = 1;
        canvas.height = 1;
        const ctx = canvas.getContext('2d')!;
        const lin = (v: number) => {
          const c = v / 255;
          return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
        };
        const pixel = (over: string, under: string) => {
          ctx.clearRect(0, 0, 1, 1);
          ctx.globalAlpha = 1;
          ctx.fillStyle = under;
          ctx.fillRect(0, 0, 1, 1);
          ctx.fillStyle = over;
          ctx.fillRect(0, 0, 1, 1);
          return Array.from(ctx.getImageData(0, 0, 1, 1).data) as number[];
        };
        const lumBytes = (px: number[]) => 0.2126 * lin(px[0]!) + 0.7152 * lin(px[1]!) + 0.0722 * lin(px[2]!);
        const ratio = (chip: string, rowCss: string) => {
          const lb = lumBytes(pixel(rowCss, rowCss));
          const lf = lumBytes(pixel(chip, rowCss));
          return (Math.max(lb, lf) + 0.05) / (Math.min(lb, lf) + 0.05);
        };
        const rowBg = getComputedStyle(row).backgroundColor;
        const alias = row.querySelector('span.font-mono') as HTMLElement | null;
        const pill = row.querySelector('[data-slot="preamble-built-in-pill"]') as HTMLElement;
        const aliasBg = alias ? getComputedStyle(alias).backgroundColor : rowBg;
        const pillBg = getComputedStyle(pill).backgroundColor;
        const chipBgPixel = pixel(pillBg, rowBg);
        const chipBgCss = `rgb(${chipBgPixel[0]}, ${chipBgPixel[1]}, ${chipBgPixel[2]})`;
        const textLum = lumBytes(pixel(getComputedStyle(pill).color, chipBgCss));
        const bgLum = lumBytes(chipBgPixel);
        const pillTextContrast = (Math.max(textLum, bgLum) + 0.05) / (Math.min(textLum, bgLum) + 0.05);
        return { rowBg, expected, pillCss: pillBg, aliasContrast: ratio(aliasBg, rowBg), pillContrast: ratio(pillBg, rowBg), pillTextContrast };
      });
      const chipSettled = (css: string) => {
        const m = css.match(/rgba\([^,]+,[^,]+,[^,]+,\s*([\d.]+)\)/);
        return m ? Math.abs(Number(m[1]) - 0.12) < 0.01 : true;
      };
      const hoverSettled = (s: Awaited<ReturnType<typeof sampleHover>>) => s.rowBg === s.expected && chipSettled(s.pillCss);
      const settledColors = async (ready?: (s: Awaited<ReturnType<typeof sampleHover>>) => boolean) => {
        let last = await sampleHover();
        await settleLayout(builtRow);
        if (ready) {
          for (let i = 0; i < 50; i++) {
            last = await sampleHover();
            if (ready(last)) break;
            await page.waitForTimeout(50);
          }
        } else {
          last = await sampleHover();
        }
        return last;
      };
      await page.mouse.move(4, 4);
      const beforeLight = await settledColors((s) => s.rowBg !== s.expected);
      expect(beforeLight.rowBg).not.toBe(beforeLight.expected);
      await builtRow.hover();
      const lightHover = await settledColors(hoverSettled);
      expect(lightHover.rowBg).toBe(lightHover.expected);
      expect(lightHover.rowBg).not.toBe(beforeLight.rowBg);
      expect(lightHover.aliasContrast).toBeGreaterThanOrEqual(1.2);
      expect(lightHover.pillContrast).toBeGreaterThanOrEqual(1.2);
      expect(lightHover.pillTextContrast).toBeGreaterThanOrEqual(4.5);

      await page.emulateMedia({ colorScheme: 'dark' });
      await page.evaluate(() => document.documentElement.classList.add('dark'));
      await page.mouse.move(4, 4);
      const beforeDark = await settledColors((s) => s.rowBg === beforeLight.rowBg);
      await builtRow.hover();
      const darkHover = await settledColors(hoverSettled);
      expect(darkHover.rowBg).toBe(darkHover.expected);
      expect(darkHover.rowBg).not.toBe(beforeDark.rowBg);
      expect(darkHover.aliasContrast).toBeGreaterThanOrEqual(1.2);
      expect(darkHover.pillContrast).toBeGreaterThanOrEqual(1.2);
      expect(darkHover.pillTextContrast).toBeGreaterThanOrEqual(4.5);
      await page.emulateMedia({ colorScheme: 'light' });
      await page.evaluate(() => document.documentElement.classList.remove('dark'));

      const firstRow = manager.locator('[data-slot="preamble-row"]').first();
      await firstRow.scrollIntoViewIfNeeded();
      const menuBtn = firstRow.getByRole('button', { name: /^More actions for/ });
      await menuBtn.hover();
      const thumb = manager.locator('.library-table [data-slot="scroll-area-thumb"]');
      await thumb.waitFor({ state: 'visible' });
      await settleLayout(thumb);
      const thumbLeft = await thumb.evaluate((el) => {
        if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) {
          throw new Error('Scrollbar thumb is invisible');
        }
        return el.getBoundingClientRect().left;
      });
      expect(await menuBtn.evaluate((el) => el.getBoundingClientRect().right)).toBeLessThanOrEqual(thumbLeft);
      await menuBtn.click();
      await page.getByRole('menu').waitFor({ state: 'visible' });
      await page.keyboard.press('Escape');
      await page.getByRole('menu').waitFor({ state: 'hidden' });

      await manager.locator('[data-table-body="preambles-scroll-body"]').evaluate((el) => { el.scrollTop = 0; });
      const editButtons = manager.locator('[data-slot="preamble-row"] > button');
      await editButtons.first().focus();
      await page.keyboard.press('PageDown');
      await page.waitForFunction(() =>
        (document.querySelector('[data-table-body="preambles-scroll-body"]')?.scrollTop ?? 0) > 20,
      );
      await editButtons.last().focus();
      await page.waitForFunction(() => {
        const body = document.querySelector('[data-table-body="preambles-scroll-body"]')!;
        const row = Array.from(body.querySelectorAll('[data-slot="preamble-row"]')).at(-1)!;
        const last = row.getBoundingClientRect();
        const viewport = body.getBoundingClientRect();
        return last.top >= viewport.top - 2 && last.bottom <= viewport.bottom + 2;
      });
      await page.setViewportSize({ width: 660, height: 800 });
      await settleLayout(manager);
      const readState = () => row.evaluate((article, projectPath) => {
        const body = document.querySelector('[data-table-body="preambles-scroll-body"]') as HTMLElement;
        const container = (body.closest('.library-table') as HTMLElement).parentElement as HTMLElement;
        const containerWidth = Math.round(container.getBoundingClientRect().width);
        const meta = article.querySelector('[data-slot="preamble-row-phone-meta"]') as HTMLElement;
        const metaVisible = getComputedStyle(meta).display !== 'none' && meta.getBoundingClientRect().height > 0;
        const aliasInner = article.querySelector('span.font-mono') as HTMLElement | null;
        const aliasCell = aliasInner?.parentElement as HTMLElement;
        const aliasVisible = !!aliasCell && aliasCell.getBoundingClientRect().width > 0 && getComputedStyle(aliasCell).display !== 'none';
        const scopeEl = Array.from(article.querySelectorAll('span[title]')).find((el) => el.getAttribute('title') === projectPath) as HTMLElement | undefined;
        const scopeVisible = scopeEl ? scopeEl.getBoundingClientRect().width > 0 && getComputedStyle(scopeEl).display !== 'none' : false;
        return { viewportSm: matchMedia('(min-width: 640px)').matches, containerWidth, metaVisible, aliasVisible, scopeVisible, metaText: meta.textContent ?? '' };
      }, folder);
      const narrowContainer = await readState();
      expect(narrowContainer.viewportSm).toBe(true);
      expect(narrowContainer.containerWidth < 640).toBe(true);
      expect(narrowContainer.metaVisible).toBe(true);
      expect(narrowContainer.metaText).toContain('review-pull-request');
      expect(narrowContainer.metaText).toContain('review-release-folder-name');
      expect(narrowContainer.aliasVisible).toBe(false);
      expect(narrowContainer.scopeVisible).toBe(false);

      const maximize = manager.getByRole('button', { name: 'Maximize dialog' });
      await maximize.click();
      await settleLayout(manager);
      const wideContainer = await readState();
      expect(wideContainer.containerWidth >= 640).toBe(true);
      expect(wideContainer.metaVisible).toBe(false);
      expect(wideContainer.aliasVisible).toBe(true);
      expect(wideContainer.scopeVisible).toBe(true);
      await manager.getByRole('button', { name: 'Restore dialog', exact: true }).click();
      await settleLayout(manager);
      const maximized = await checkWidth(1920, true);
      expect(maximized.automaticTrackW).toBeGreaterThanOrEqual(wide.automaticTrackW);
      expect(maximized.nameW).toBeGreaterThan(wide.nameW);
      fixture.assertNoBrowserErrors();
    }, undefined, { classicScrollbars: true });
  });

  test('fits Last modified headers in six languages and keeps the alias box pill-height and truncating', async () => {
    await withChromiumFixture('library-headers-and-alias-box', async (fixture) => {
      const { page, integration } = fixture;
      const current = await integration.client.get<PreamblesSnapshot>('/api/v1/preambles');
      await integration.client.post<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: current.revision,
        preamble: {
          enabled: false,
          title: 'Long alias sample',
          snippetShortName: 'alias_that_is_longer_than_its_track',
          content: 'Body',
          scope: { type: 'global' },
        },
      });
      await page.setViewportSize({ width: 820, height: 1000 });
      const languages = { en, es, ja, vi, 'zh-CN': zhCN, 'zh-TW': zhTW };
      for (const [lang, labels] of Object.entries(languages)) {
        if (lang !== 'en') await page.evaluate((l) => localStorage.setItem('pref_language', l), lang);
        await page.goto(integration.garcon.baseUrl);
        await page.getByRole('button', { name: labels.sidebar_actions_more, exact: true }).click();
        await page.getByRole('menuitem', { name: labels.preambles_title, exact: true }).click();
        const dialog = page.getByRole('dialog', { name: labels.preambles_title, exact: true });
        await dialog.waitFor({ state: 'visible' });
        await dialog.locator('[data-slot="preamble-row"]').first().waitFor();

        await settleLayout(dialog);
        const result = await dialog.evaluate((dlg, headersText) => {
          const headRow = Array.from((dlg.querySelector('.library-table') as HTMLElement).children).find((el) => el.classList.contains('row')) as HTMLElement;
          const headerResults = headersText.map((text) => {
            const span = Array.from(headRow.children).find((el) => el.textContent?.trim() === text) as HTMLElement | undefined;
            if (!span) return { text, ok: false, why: 'missing header' };
            const r = span.getBoundingClientRect();
            if (r.width === 0) return { text, ok: false, why: 'hidden header' };
            const word = (span.querySelector('button span.truncate') ?? span) as HTMLElement;
            return { text, ok: word.scrollWidth <= word.clientWidth + 1, scrollW: word.scrollWidth, clientW: word.clientWidth };
          });
          const pills = Array.from(dlg.querySelectorAll('[data-slot="preamble-built-in-pill"]')) as HTMLElement[];
          const builtRow = pills[0]?.closest('[data-slot="preamble-row"]') as HTMLElement;
          const builtAliasBox = builtRow?.querySelector('span.font-mono') as HTMLElement;
          const rows = Array.from(dlg.querySelectorAll('[data-slot="preamble-row"]')) as HTMLElement[];
          const longRow = rows.find((r) => r.querySelector('span.font-mono')?.textContent === 'alias_that_is_longer_than_its_track');
          const longBox = longRow?.querySelector('span.font-mono') as HTMLElement | undefined;
          return {
            headerResults,
            pillH: pills[0]?.getBoundingClientRect().height ?? 0,
            aliasH: builtAliasBox?.getBoundingClientRect().height ?? -1,
            outerOverflowY: builtAliasBox ? getComputedStyle(builtAliasBox.parentElement!).overflowY : '',
            longAliasOk: longBox ? getComputedStyle(longBox).textOverflow === 'ellipsis' && longBox.scrollWidth > longBox.clientWidth && longBox.getBoundingClientRect().width <= (longBox.parentElement as HTMLElement).getBoundingClientRect().width + 1 : false,
          };
        }, [labels.preambles_last_modified, labels.preambles_snippet_short_name_label, labels.preambles_new_chats]);
        expect(result.headerResults.map((h) => h.ok), lang).toEqual([true, true, true]);
        expect(result.aliasH, lang).toBe(result.pillH);
        expect(result.outerOverflowY, lang).toBe('visible');
        expect(result.longAliasOk, lang).toBe(true);
      }
      fixture.assertNoBrowserErrors();
    });
  });
  test('sorts with arrows, fixed titles and row height, Enter, Move rules, memory and narrow widths', async () => {
    await withChromiumFixture('library-column-sort', async (fixture) => {
      const { page, integration } = fixture;
      const { client } = integration;
      let catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
      const seeds = [
        { title: 'Zebra', snippetShortName: 'zeta', enabled: true },
        { title: 'Alpha', enabled: true },
        { title: 'beta', snippetShortName: 'alpha', enabled: false },
        { title: 'gamma', snippetShortName: 'beta', enabled: true },
      ];
      for (const seed of seeds) {
        const res = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
          expectedRevision: catalog.revision,
          preamble: { content: `Body for ${seed.title}`, scope: { type: 'global' }, ...seed },
        });
        catalog = res.snapshot;
      }

      await page.setViewportSize({ width: 1440, height: 900 });
      const { dialog: manager } = await openPreambles(page, integration.garcon.baseUrl);
      const ownRows = manager.locator(
        '[data-slot="preamble-row"]:not(:has([data-slot="preamble-built-in-pill"]))',
      );
      const ownTitles = ownRows.locator('[data-slot="preamble-row-title"]');
      const headerBtn = (key: string) => manager.locator(`[data-sort-key="${key}"] button`);
      await browserExpect(ownRows).toHaveCount(4);
      const ownOrder = await ownTitles.allTextContents();

      const headerBox = await manager.locator('.library-table > .row').boundingBox();
      expect(headerBox!.height).toBeGreaterThanOrEqual(30);
      expect(headerBox!.height).toBeLessThanOrEqual(34);

      const nameLabel = headerBtn('name').locator('span.truncate');
      const before = await nameLabel.boundingBox();
      await headerBtn('name').focus();
      await browserExpect(headerBtn('name').locator('svg')).toHaveCSS('opacity', '1');
      const focused = await nameLabel.boundingBox();
      expect(focused!.x).toBeCloseTo(before!.x, 0);
      expect(focused!.width).toBeCloseTo(before!.width, 0);

      await page.keyboard.press('Enter');
      await browserExpect(headerBtn('name')).toHaveAttribute('aria-pressed', 'true');
      const afterSort = await nameLabel.boundingBox();
      expect(afterSort!.x).toBeCloseTo(before!.x, 0);
      expect(afterSort!.y).toBeCloseTo(before!.y, 0);

      await headerBtn('name').click();
      await headerBtn('name').click();
      await browserExpect(headerBtn('name')).toHaveAttribute('aria-pressed', 'false');

      await manager.locator('input[type="radio"][value="automatic"]').check({ force: true });
      const orderNote = manager.locator('[data-slot="preambles-automatic-order"]');
      const menu = page.getByRole('menu');
      const moveUp = page.getByRole('menuitem', { name: 'Move up', exact: true });
      await browserExpect(orderNote).toBeVisible();
      await manager.getByRole('button', { name: 'More actions for Zebra', exact: true }).click();
      await browserExpect(moveUp).toBeVisible();
      await page.keyboard.press('Escape');
      await browserExpect(menu).toBeHidden();

      await headerBtn('name').click();
      await browserExpect(orderNote).toHaveCount(0);
      await manager.getByRole('button', { name: 'More actions for Zebra', exact: true }).click();
      await browserExpect(moveUp).toHaveCount(0);
      await page.keyboard.press('Escape');
      await browserExpect(menu).toBeHidden();

      await headerBtn('name').click();
      await headerBtn('name').click();
      await browserExpect(headerBtn('name')).toHaveAttribute('aria-pressed', 'false');
      await browserExpect(orderNote).toBeVisible();
      await manager.getByRole('button', { name: 'More actions for Zebra', exact: true }).click();
      await browserExpect(moveUp).toBeVisible();
      await page.keyboard.press('Escape');
      await browserExpect(menu).toBeHidden();

      await manager.locator('input[type="radio"][value="all"]').check({ force: true });
      await headerBtn('name').click();
      await browserExpect(headerBtn('name')).toHaveAttribute('aria-pressed', 'true');
      const rememberedOrder = await ownTitles.allTextContents();
      await openPreambles(page, integration.garcon.baseUrl);
      await browserExpect(headerBtn('name')).toHaveAttribute('aria-pressed', 'true');
      await browserExpect(ownTitles).toHaveText(rememberedOrder);

      await headerBtn('alias').click();
      await browserExpect(headerBtn('alias')).toHaveAttribute('aria-pressed', 'true');
      await page.setViewportSize({ width: 390, height: 844 });
      await browserExpect(ownTitles).toHaveText(ownOrder);
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem('preambles-sort-v1') ?? 'null'))).toEqual({
        key: 'alias',
        direction: 'asc',
      });
      await browserExpect(page.locator('[data-slot="sort-header"] button:visible')).toHaveCount(2);
      const heights = await page
        .locator('[data-slot="sort-header"] button:visible')
        .evaluateAll((els) => els.map((el) => el.getBoundingClientRect().height));
      expect(heights.every((h) => h >= 32)).toBe(true);

      await page.setViewportSize({ width: 1440, height: 900 });
      await browserExpect(headerBtn('alias')).toHaveAttribute('aria-pressed', 'true');
      await page.setViewportSize({ width: 390, height: 844 });
      await browserExpect(ownTitles).toHaveText(ownOrder);

      await headerBtn('automatic').click();
      await browserExpect(headerBtn('automatic')).toHaveAttribute('aria-pressed', 'true');
      const beforeJump = await ownTitles.allTextContents();
      const zRow = ownRows.filter({ has: page.getByText('Zebra', { exact: true }) });
      const zSwitch = zRow.getByRole('switch');
      await zRow.getByRole('button', { name: 'More actions for Zebra', exact: true }).focus();
      await page.keyboard.press('Shift+Tab');
      await browserExpect(zSwitch).toBeFocused();
      await page.keyboard.press('Space');
      await browserExpect(zSwitch).toHaveAttribute('aria-checked', 'false');
      await browserExpect
        .poll(async () => (await ownTitles.allTextContents()).indexOf('Zebra') - beforeJump.indexOf('Zebra'))
        .toBeGreaterThanOrEqual(2);
      await browserExpect(zSwitch).toBeFocused();

      const aRow = ownRows.filter({ has: page.getByText('Alpha', { exact: true }) });
      const aSwitch = aRow.getByRole('switch');
      await aSwitch.click();
      await browserExpect(aSwitch).toHaveAttribute('aria-checked', 'false');
      await browserExpect
        .poll(() => page.evaluate(() => document.activeElement === document.body))
        .toBe(true);
      fixture.assertNoBrowserErrors();
    });
  });

  test('centres Scheduled Active title over its switch with arrows and uncut words in all languages', async () => {
    const labels = { en, es, ja, vi, 'zh-CN': zhCN, 'zh-TW': zhTW };
    await withChromiumFixture('scheduled-active-title-center', async ({ page, integration }) => {
      const { client } = integration;
      const agent = integration.directAgents.openAi;
      const tomorrow = new Date(Date.now() + 86_400_000);
      tomorrow.setUTCSeconds(0, 0);
      await client.createScheduledPrompt({
        expectedRevision: (await client.getScheduledPrompts()).revision,
        scheduledPrompt: {
          name: 'Center check schedule',
          schedule: { type: 'once', runAtUtc: tomorrow.toISOString() },
          target: {
            type: 'new-chat', executorId: client.executorId, agentId: agent.agentId,
            projectPath: integration.executionDirs.project, model: agent.provider.model,
            apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
            modelProtocol: agent.provider.protocol, permissionMode: 'default', thinkingMode: 'none',
            agentSettingsById: { [agent.agentId]: agent.agentSettings }, tags: [], preambleChoice: { mode: 'defaults' },
          },
          prompt: 'Check center alignment.',
        },
      });
      const measureCenters = (dlg: Locator) => dlg.evaluate((d) => {
        const label = d.querySelector('[data-sort-key="active"] button span.truncate') as HTMLElement;
        const sw = d.querySelector('[data-slot="scheduled-prompt-row"] [role="switch"]') as HTMLElement;
        const lr = label.getBoundingClientRect();
        const sr = sw.getBoundingClientRect();
        return {
          deltaCenter: Math.abs(lr.left + lr.width / 2 - (sr.left + sr.width / 2)),
          labelW: lr.width,
          labelLeft: lr.left,
          fits: label.scrollWidth <= label.clientWidth + 1,
        };
      });

      for (const [lang, m] of Object.entries(labels)) {
        await page.setViewportSize({ width: 1440, height: 844 });
        if (lang !== 'en') await page.evaluate((l) => localStorage.setItem('pref_language', l), lang);
        await page.goto(integration.garcon.baseUrl);
        const more = page.getByRole('button', { name: m.sidebar_actions_more, exact: true }).first();
        await more.click();
        await page.getByRole('menuitem', { name: m.sidebar_actions_scheduled_prompts, exact: true }).click();
        const dialog = page.getByRole('dialog', { name: m.scheduled_prompts_title, exact: true });
        await browserExpect(dialog.locator('[data-slot="scheduled-prompt-row"]').first()).toBeVisible();
        const activeBtn = dialog.locator('[data-sort-key="active"] button');
        for (const width of [1440, 390]) {
          await page.setViewportSize({ width, height: 844 });
          await dialog.locator('[data-sort-key="name"] button').focus();
          await browserExpect(activeBtn.locator('svg')).toHaveCSS('opacity', '0');
          await browserExpect.poll(async () => (await measureCenters(dialog)).deltaCenter).toBeLessThanOrEqual(1.5);
          const b = await measureCenters(dialog);
          expect(b.deltaCenter).toBeLessThanOrEqual(1.5);
          expect(b.fits, `${lang} ${width} label fits`).toBe(true);
          await activeBtn.focus();
          await browserExpect(activeBtn.locator('svg')).toHaveCSS('opacity', '1');
          await browserExpect.poll(async () => (await measureCenters(dialog)).deltaCenter).toBeLessThanOrEqual(1.5);
          const a = await measureCenters(dialog);
          expect(Math.abs(a.labelLeft - b.labelLeft)).toBeLessThanOrEqual(0.5);
          expect(Math.abs(a.labelW - b.labelW)).toBeLessThanOrEqual(0.5);
          expect(a.fits, `${lang} ${width} label fits with arrow`).toBe(true);
        }
      }
    });
  });

  test('applies Scheduled sort only while its Goes to title is visible and remembers choice', async () => {
    await withChromiumFixture('scheduled-goes-to-title-visibility', async ({ page, integration }) => {
      const { client } = integration;
      const agent = integration.directAgents.openAi;
      const nextBase = Date.now() + 86_400_000;
      for (const [dir, title, days] of [
        ['zeta-dir', 'Goes Zeta', 2],
        ['alpha-dir', 'Goes Alpha', 4],
        ['mid-dir', 'Goes Mid', 1],
      ] as const) {
        const runAt = new Date(nextBase + (days - 1) * 86_400_000);
        runAt.setUTCSeconds(0, 0);
        await mkdir(join(integration.executionDirs.project, dir), { recursive: true });
        await client.createScheduledPrompt({
          expectedRevision: (await client.getScheduledPrompts()).revision,
          scheduledPrompt: {
            name: title,
            schedule: { type: 'once', runAtUtc: runAt.toISOString() },
            target: {
              type: 'new-chat', executorId: client.executorId, agentId: agent.agentId,
              projectPath: join(integration.executionDirs.project, dir), model: agent.provider.model,
              apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
              modelProtocol: agent.provider.protocol, permissionMode: 'default', thinkingMode: 'none',
              agentSettingsById: { [agent.agentId]: agent.agentSettings }, tags: [], preambleChoice: { mode: 'defaults' },
            },
            prompt: 'Order by Goes to.',
          },
        });
      }
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(integration.garcon.baseUrl);
      const openScheduled = async () => {
        if (await page.evaluate(() => matchMedia('(max-width: 768px)').matches)) {
          await page.getByRole('button', { name: 'Menu', exact: true }).first().click();
        }
        await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
        await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
        await dialog.locator('[data-slot="scheduled-prompt-row"]').first().waitFor({ state: 'visible' });
        return dialog;
      };

      const ownOrder = ['Goes Zeta', 'Goes Alpha', 'Goes Mid'];
      const targetOrder = ['Goes Alpha', 'Goes Mid', 'Goes Zeta'];
      const storedTarget = { key: 'target', direction: 'asc' };

      let dialog = await openScheduled();
      const titles = dialog.locator(
        '[data-slot="scheduled-prompt-row"] button[id^="scheduled-prompt-"] span.truncate.text-sm.font-medium',
      );
      const targetHeader = dialog.locator('[data-sort-key="target"]');
      await browserExpect(titles).toHaveText(ownOrder);

      await dialog.locator('[data-sort-key="target"] button').click();
      await browserExpect(titles).toHaveText(targetOrder);
      expect(await targetHeader.evaluate((el) => el.clientWidth)).toBeGreaterThan(0);

      await page.setViewportSize({ width: 820, height: 1000 });
      await browserExpect.poll(() => targetHeader.evaluate((el) => el.clientWidth)).toBe(0);
      await browserExpect(titles).toHaveText(ownOrder);
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem('scheduled-prompts-sort-v1') ?? 'null'))).toEqual(storedTarget);

      const midRow = dialog.locator('[data-slot="scheduled-prompt-row"]').nth(1);
      await midRow.locator('button').last().click();
      const moveTop = page.getByRole('menuitem', { name: 'Move to top' });
      await browserExpect(moveTop).toBeVisible();
      expect(await moveTop.getAttribute('data-disabled')).toBeNull();
      await page.keyboard.press('Escape');

      await page.setViewportSize({ width: 1440, height: 900 });
      await browserExpect(titles).toHaveText(targetOrder);

      await page.setViewportSize({ width: 600, height: 900 });
      await page.evaluate(() => {
        const raw = JSON.parse(localStorage.getItem('pref_local_settings') ?? '{}');
        localStorage.setItem('pref_local_settings', JSON.stringify({ ...raw, uiZoom: '80' }));
      });
      await page.goto(integration.garcon.baseUrl);
      dialog = await openScheduled();
      expect(await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--ui-scale').trim())).toBe('0.8');
      const targetRectW = await dialog.locator('[data-sort-key="target"]').evaluate((el) => el.getBoundingClientRect().width);
      expect(targetRectW).toBe(0);
      await browserExpect(dialog.locator('[data-slot="scheduled-prompt-row"] button[id^="scheduled-prompt-"] span.truncate.text-sm.font-medium')).toHaveText(ownOrder);
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem('scheduled-prompts-sort-v1') ?? 'null'))).toEqual(storedTarget);

      const nextRunBtn = dialog.locator('[data-sort-key="nextRun"] button');
      await browserExpect(nextRunBtn).toBeVisible();
      expect(await dialog.locator('[data-sort-key="nextRun"]').evaluate((el) => el.clientWidth)).toBeGreaterThan(0);
      const nextCells = dialog.locator('[data-slot="scheduled-prompt-next-run"]');
      expect(new Set(await nextCells.allTextContents()).size).toBe(3);
      await nextRunBtn.click();
      await browserExpect(nextRunBtn).toHaveAttribute('aria-pressed', 'true');
      await browserExpect(
        dialog.locator('[data-slot="scheduled-prompt-row"] button[id^="scheduled-prompt-"] span.truncate.text-sm.font-medium'),
      ).toHaveText(['Goes Mid', 'Goes Zeta', 'Goes Alpha']);
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem('scheduled-prompts-sort-v1') ?? 'null'))).toEqual({
        key: 'nextRun',
        direction: 'asc',
      });
    });
  });
});
