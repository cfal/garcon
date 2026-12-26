import { describe, expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, type Locator, type Page } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import type { PersistedWorkspaceLayoutV2 } from '../../../contract/workspace-layout.js';
import type { ThemePreference } from '../../../web/src/lib/theme/themes.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { seedCombinedAnchorHistory } from '../../support/combined-anchor-history.js';
import {
  closeChromiumBrowser,
  withChromiumFixture,
  type ChromiumFixture,
} from '../../support/chromium-fixture.js';
import {
  canonicalFilesWindowId,
  clickWorkspaceWindowAddAction,
  collapseCanonicalFilesWindow,
} from '../../support/chromium-workspace.js';

const WINDOW_SELECTOR = '[data-workspace-window-id]';
const TWO_TRUNCATED_CLOSABLE_TABS_WIDTH = 178;
const MAX_DROP_ZONE_NUDGE_PASSES = 3;
const HYBRID_POINTER_BLINK_SETTINGS =
  '--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=6';
const IPAD_TRACKPAD_BLINK_SETTINGS =
  '--blink-settings=primaryHoverType=1,availableHoverTypes=3,primaryPointerType=2,availablePointerTypes=6';

function conversationPanel(page: Page, windowId: string): Locator {
  return page.locator(
    `[data-workspace-window-id="${windowId}"] [data-conversation-panel="chat-view:${windowId}"]`,
  );
}

async function waitForCurrentWorkspaceWindow(page: Page, windowId: string): Promise<void> {
  await page.waitForFunction(
    (expectedWindowId) =>
      document
        .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
        ?.getAttribute('data-workspace-window-current') === 'true',
    windowId,
  );
}

async function waitForChatReadingPosition(
  page: Page,
  windowId: string,
  reading: { rowId: string; offset: number },
): Promise<void> {
  await page.waitForFunction(
    ({ id, reading }) => {
      const viewport = document.querySelector<HTMLElement>(
        `[data-conversation-panel="chat-view:${id}"] [data-chat-scroll-viewport]`,
      );
      const row = viewport?.querySelector<HTMLElement>(`[data-chat-row-id="${reading.rowId}"]`);
      return (
        viewport &&
        row &&
        Math.abs(
          row.getBoundingClientRect().top - viewport.getBoundingClientRect().top - reading.offset,
        ) < 3
      );
    },
    { id: windowId, reading },
  );
}

async function runGit(projectPath: string, args: string[]): Promise<void> {
  const child = Bun.spawn(['git', ...args], {
    cwd: projectPath,
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  });
  const [stderr, exitCode] = await Promise.all([new Response(child.stderr).text(), child.exited]);
  if (exitCode !== 0) throw new Error(`git ${args[0]} failed: ${stderr.trim()}`);
}

async function createGitFixture(projectPath: string): Promise<void> {
  await runGit(projectPath, ['init', '-b', 'main']);
  await runGit(projectPath, ['config', 'user.email', 'test@example.com']);
  await runGit(projectPath, ['config', 'user.name', 'Chromium Test']);
  await writeFile(join(projectPath, 'workspace.txt'), 'baseline\n', 'utf8');
  await runGit(projectPath, ['add', 'workspace.txt']);
  await runGit(projectPath, ['commit', '-m', 'baseline revision']);
}

async function createChat(fixture: ChromiumFixture, content: string): Promise<string> {
  const chatId = fixture.integration.newChatId();
  const started = await fixture.integration.client.startDirectChat({
    chatId,
    content,
    projectPath: fixture.integration.dirs.project,
    agent: fixture.integration.directAgents.openAi,
  });
  await fixture.integration.client.waitForTurnTerminal(chatId, started.turnId);
  return chatId;
}

function scrollableTurn(label: string, index: number, words = 60): string {
  return `${label}-turn-${index} ${Array.from(
    { length: words }, (_, wordIndex) => `${label}-wrapping-word-${wordIndex + 1}`,
  ).join(' ')}`;
}

async function createScrollableChat(fixture: ChromiumFixture, label: string, words?: number): Promise<string> {
  const chatId = await createChat(fixture, scrollableTurn(label, 0, words));
  for (let index = 1; index < 8; index++) {
    const turn = await fixture.integration.client.runDirectChat({
      chatId, content: scrollableTurn(label, index, words), agent: fixture.integration.directAgents.openAi,
    });
    await fixture.integration.client.waitForTurnTerminal(chatId, turn.turnId);
  }
  return chatId;
}

async function prepareReaderSplit(fixture: ChromiumFixture, chatId: string) {
  const { page } = fixture;
  await openChat(fixture, chatId);
  const source = await page.locator('[data-workspace-window-current="true"]')
    .getAttribute('data-workspace-window-id');
  if (!source) throw new Error('Missing source Chat window');
  await openWindowTab(page, source, 'Open Chat Map');
  await page.locator(`[id="${source}-tab-chat-view:${source}"]`).click();
  const sourceFeed = `[data-conversation-panel="chat-view:${source}"] [data-chat-scroll-viewport]`;
  return { source, sourceFeed, feed: page.locator(sourceFeed) };
}

async function firstReaderPositionAfterSplit(
  page: Page,
  source: string,
  chatId: string,
  target: { attribute: 'data-chat-row-id' | 'data-chat-anchor-id'; id: string },
) {
  const movedPanel = `[data-conversation-panel-chat-id="${chatId}"]:not([data-conversation-panel="chat-view:${source}"])`;
  const [first] = await Promise.all([
    page.waitForFunction(({ movedPanel, target }) => {
      const feed = document.querySelector(`${movedPanel} [data-chat-scroll-viewport]`);
      const node = feed?.querySelector(`[${target.attribute}="${CSS.escape(target.id)}"]`);
      if (!feed || !node) return null;
      const view = feed.getBoundingClientRect();
      const rect = node.getBoundingClientRect();
      const top = Math.max(view.top, rect.top);
      const bottom = Math.min(view.bottom, rect.bottom);
      if (bottom <= top) return null;
      const hit = document.elementFromPoint(rect.left + rect.width / 2, (top + bottom) / 2);
      if (!node.contains(hit)) return null;
      return { offset: rect.top - view.top, expanded: node.getAttribute('aria-expanded') };
    }, { movedPanel, target }),
    page.locator(`[data-workspace-window-menu="${source}"] [data-workspace-window-tab-action="move-new-bottom"]`).click(),
  ]);
  return (await first.jsonValue())!;
}

async function openChat(fixture: ChromiumFixture, chatId: string): Promise<void> {
  const response = await fixture.page.goto(
    `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`,
    { waitUntil: 'domcontentloaded' },
  );
  if (!response?.ok()) throw new Error(`SPA navigation failed with ${response?.status()}.`);
  await fixture.page
    .locator('[data-workspace-window-current="true"]')
    .waitFor({ state: 'visible' });
  await fixture.page
    .locator(`[data-sidebar-virtual-row="${chatId}"]`)
    .waitFor({ state: 'visible' });
}

async function openNewWindow(page: Page, label: string): Promise<string> {
  const existingWindowIds = new Set(
    await page.locator(WINDOW_SELECTOR).evaluateAll((windows) =>
      windows.flatMap((workspaceWindow) => {
        const windowId = workspaceWindow.getAttribute('data-workspace-window-id');
        return windowId ? [windowId] : [];
      }),
    ),
  );
  const sourceWindow = page.locator('[data-workspace-window-current="true"]');
  const sourceWindowId = await sourceWindow.getAttribute('data-workspace-window-id');
  const previousActiveSurfaceId = await sourceWindow.getAttribute(
    'data-workspace-window-active-surface',
  );
  if (!sourceWindowId) throw new Error('Current workspace window has no ID.');
  await clickWorkspaceWindowAddAction(page, label, sourceWindowId);
  await page.waitForFunction(
    ({ expectedWindowId, previousSurfaceId }) => {
      const workspaceWindow = document.querySelector<HTMLElement>(
        `[data-workspace-window-id="${expectedWindowId}"]`,
      );
      return (
        workspaceWindow?.dataset.workspaceWindowCurrent === 'true' &&
        workspaceWindow.dataset.workspaceWindowActiveSurface !== previousSurfaceId
      );
    },
    {
      expectedWindowId: sourceWindowId,
      previousSurfaceId: previousActiveSurfaceId,
    },
  );
  await page.locator(`[data-workspace-window-menu-trigger="${sourceWindowId}"]`).click();
  await page
    .locator(
      `[data-workspace-window-menu="${sourceWindowId}"] [data-workspace-window-tab-action="move-new-right"]`,
    )
    .click();
  await page.waitForFunction(
    (expectedCount) =>
      document.querySelectorAll('[data-workspace-window-id]').length === expectedCount,
    existingWindowIds.size + 1,
  );
  const openedWindowId = (
    await page.locator(WINDOW_SELECTOR).evaluateAll((windows) =>
      windows.flatMap((workspaceWindow) => {
        const windowId = workspaceWindow.getAttribute('data-workspace-window-id');
        return windowId ? [windowId] : [];
      }),
    )
  ).find((windowId) => !existingWindowIds.has(windowId));
  if (!openedWindowId) throw new Error(`Opening ${label} did not create a new window.`);
  await page.waitForFunction(
    (expectedWindowId) =>
      document
        .querySelector('[data-workspace-window-current="true"]')
        ?.getAttribute('data-workspace-window-id') === expectedWindowId,
    openedWindowId,
  );
  return openedWindowId;
}

async function openWindowTab(page: Page, windowId: string, label: string): Promise<void> {
  await clickWorkspaceWindowAddAction(page, label, windowId);
}

interface ChatTranscriptPresentation {
  backgroundColor: string;
  contentLeft: number;
  contentRight: number;
  firstRowTop: number;
  fontFamily: string;
  fontSize: string;
  letterSpacing: string;
  lineHeight: string;
  rowGap: number;
}

async function chatTranscriptPresentation(root: Locator): Promise<ChatTranscriptPresentation> {
  await root.locator('[data-chat-message-type="assistant-message"]').waitFor({ state: 'visible' });
  return root.evaluate((rootElement) => {
    const root = rootElement as HTMLElement;
    const viewport = root.querySelector<HTMLElement>('[data-chat-scroll-viewport], [role="log"]');
    const firstRow = root.querySelector<HTMLElement>('[data-chat-message-type="user-message"]');
    const secondRow = root.querySelector<HTMLElement>(
      '[data-chat-message-type="assistant-message"]',
    );
    if (!viewport || !firstRow || !secondRow) {
      throw new Error('Chat transcript presentation is incomplete.');
    }
    const viewportRect = viewport.getBoundingClientRect();
    const firstRect = firstRow.getBoundingClientRect();
    const secondRect = secondRow.getBoundingClientRect();
    const styles = getComputedStyle(secondRow);
    const round = (value: number): number => Math.round(value * 10) / 10;
    return {
      backgroundColor: getComputedStyle(root).backgroundColor,
      contentLeft: round(secondRect.left - viewportRect.left),
      contentRight: round(viewportRect.right - secondRect.right),
      firstRowTop: round(firstRect.top - viewportRect.top),
      fontFamily: styles.fontFamily,
      fontSize: styles.fontSize,
      letterSpacing: styles.letterSpacing,
      lineHeight: styles.lineHeight,
      rowGap: round(secondRect.top - firstRect.bottom),
    };
  });
}

async function waitForTabLabelMode(
  page: Page,
  windowId: string,
  mode: 'full' | 'truncated' | 'icon-only',
): Promise<void> {
  await page.waitForFunction(
    ({ expectedWindowId, expectedMode }) =>
      document
        .querySelector(`[data-workspace-window-tabs="${expectedWindowId}"]`)
        ?.getAttribute('data-workspace-tab-label-mode') === expectedMode,
    { expectedWindowId: windowId, expectedMode: mode },
  );
}

async function setTabRailWidth(page: Page, windowId: string, width: number | null): Promise<void> {
  await page
    .locator(`[data-workspace-window-tabs="${windowId}"]`)
    .evaluate((element, nextWidth) => {
      (element as HTMLElement).style.flex = nextWidth === null ? '' : `0 0 ${nextWidth}px`;
    }, width);
}

async function verifyAdaptiveTabLabels(page: Page, windowId: string): Promise<void> {
  await waitForTabLabelMode(page, windowId, 'full');
  const tabViewport = page.locator(`[data-workspace-window-tabs="${windowId}"]`);
  const measuredCount = await page
    .locator(`[data-workspace-window-id="${windowId}"] [data-window-tab-measure-id]`)
    .count();
  expect(measuredCount).toBe(2);

  await setTabRailWidth(page, windowId, TWO_TRUNCATED_CLOSABLE_TABS_WIDTH);
  await waitForTabLabelMode(page, windowId, 'truncated');
  expect(await tabViewport.locator('[role="tab"]').count()).toBe(2);

  await setTabRailWidth(page, windowId, 58);
  await waitForTabLabelMode(page, windowId, 'icon-only');
  expect(await tabViewport.locator('[role="tab"]').count()).toBe(2);

  await setTabRailWidth(page, windowId, 28);
  await waitForTabLabelMode(page, windowId, 'icon-only');
  await page.waitForFunction(
    (expectedWindowId) =>
      document.querySelectorAll(`[data-workspace-window-tabs="${expectedWindowId}"] [role="tab"]`)
        .length === 1,
    windowId,
  );
  expect(await tabViewport.locator('[role="tab"]').count()).toBe(1);

  await setTabRailWidth(page, windowId, null);
  await waitForTabLabelMode(page, windowId, 'full');
}

async function openChatTabBelow(
  page: Page,
  windowId: string,
  expectedTranscriptText: string,
  expectedSourceSurfaceId = 'singleton:git-compare',
): Promise<string> {
  const previousCount = await page.locator(WINDOW_SELECTOR).count();
  await page.locator(`[id="${windowId}-tab-chat-view:${windowId}"]`).click({ button: 'right' });
  const closeItem = page.getByRole('menuitem', {
    name: 'Close tab',
    exact: true,
  });
  expect(await closeItem.getAttribute('data-disabled')).not.toBeNull();
  await page.getByRole('menuitem', { name: 'Move to new window below', exact: true }).click();
  await page.waitForFunction(
    (expectedCount) =>
      document.querySelectorAll('[data-workspace-window-id]').length === expectedCount,
    previousCount + 1,
  );
  const openedWindowId = await page
    .locator('[data-workspace-window-current="true"]')
    .getAttribute('data-workspace-window-id');
  if (!openedWindowId || openedWindowId === windowId) {
    throw new Error('Chat tab context action did not create a new current window.');
  }
  await page.waitForFunction(
    ({ expectedWindowId, expectedSurfaceId }) =>
      document
        .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
        ?.getAttribute('data-workspace-window-active-surface') === expectedSurfaceId,
    {
      expectedWindowId: openedWindowId,
      expectedSurfaceId: `chat-view:${openedWindowId}`,
    },
  );
  await conversationPanel(page, openedWindowId)
    .getByText(expectedTranscriptText, { exact: true })
    .waitFor();
  expect(
    await page
      .locator(
        `[data-workspace-window-id="${windowId}"] [data-window-tab-measure-id="chat-view:${windowId}"]`,
      )
      .count(),
  ).toBe(0);
  expect(
    await page
      .locator(`[data-workspace-window-id="${windowId}"]`)
      .getAttribute('data-workspace-window-active-surface'),
  ).toBe(expectedSourceSurfaceId);
  await page.locator(`[data-workspace-window-menu-trigger="${openedWindowId}"]`).click();
  expect(
    await page
      .locator(
        `[data-workspace-window-menu="${openedWindowId}"] [data-workspace-window-tab-action="move-new-right"]`,
      )
      .getAttribute('data-disabled'),
  ).not.toBeNull();
  expect(
    await page
      .locator(
        `[data-workspace-window-menu="${openedWindowId}"] [data-workspace-window-tab-action="move-to-window"]`,
      )
      .count(),
  ).toBe(2);
  await page.keyboard.press('Escape');
  return openedWindowId;
}

async function verifySeparators(page: Page): Promise<void> {
  const result = await page.evaluate(() => {
    const metrics = [
      ...document.querySelectorAll<HTMLElement>('[data-workspace-window-separator-line]'),
    ].map((line) => {
      const bounds = line.getBoundingClientRect();
      return {
        orientation: line.parentElement?.getAttribute('aria-orientation'),
        width: bounds.width,
        height: bounds.height,
        color: getComputedStyle(line).backgroundColor,
      };
    });
    const chatList = document.querySelector<HTMLElement>('[data-workspace-chat-list]');
    if (!chatList) throw new Error('Missing chat-list divider.');
    const chatListStyle = getComputedStyle(chatList);
    const dividerColor =
      Number.parseFloat(chatListStyle.borderRightWidth) > 0
        ? chatListStyle.borderRightColor
        : chatListStyle.borderLeftColor;
    return { metrics, dividerColor };
  });
  const vertical = result.metrics.find((entry) => entry.orientation === 'vertical');
  const horizontal = result.metrics.find((entry) => entry.orientation === 'horizontal');
  if (!vertical || !horizontal) throw new Error('Missing both workspace separator axes.');
  expect(vertical.width).toBe(1);
  expect(vertical.height).toBeGreaterThan(1);
  expect(horizontal.height).toBe(1);
  expect(horizontal.width).toBeGreaterThan(1);
  expect(vertical.color).toBe(result.dividerColor);
  expect(horizontal.color).toBe(result.dividerColor);
}

async function verifyFocusedWindow(
  page: Page,
  focusedWindowId: string,
  inactiveWindowId: string,
): Promise<void> {
  await page
    .locator(`[data-workspace-window-titlebar="${focusedWindowId}"]`)
    .click({ position: { x: 3, y: 3 } });
  await page.waitForFunction(
    (expectedWindowId) =>
      document
        .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
        ?.getAttribute('data-workspace-window-current') === 'true',
    focusedWindowId,
  );
  expect(await page.locator('[data-workspace-window-focus-ring]').count()).toBe(0);
  const focusedClasses =
    (await page
      .locator(`[data-workspace-window-titlebar="${focusedWindowId}"]`)
      .getAttribute('class')) ?? '';
  const inactiveClasses =
    (await page
      .locator(`[data-workspace-window-titlebar="${inactiveWindowId}"]`)
      .getAttribute('class')) ?? '';
  const focusedTabClasses =
    (await page
      .locator(`[data-workspace-window-id="${focusedWindowId}"] [role="tab"][aria-selected="true"]`)
      .getAttribute('class')) ?? '';
  const inactiveTabClasses =
    (await page
      .locator(
        `[data-workspace-window-id="${inactiveWindowId}"] [role="tab"][aria-selected="true"]`,
      )
      .getAttribute('class')) ?? '';
  expect(focusedClasses.includes('bg-workspace-window-titlebar-active')).toBe(true);
  expect(inactiveClasses.includes('bg-workspace-window-titlebar')).toBe(true);
  expect(inactiveClasses.includes('bg-workspace-window-titlebar-active')).toBe(false);
  expect(focusedTabClasses.includes('bg-workspace-window-tab-selected')).toBe(true);
  expect(inactiveTabClasses.includes('bg-workspace-window-tab-selected-inactive')).toBe(true);
}

async function verifyWorkspaceChromeThemes(
  page: Page,
  focusedWindowId: string,
  inactiveWindowId: string,
): Promise<void> {
  const originalPreference = await page.evaluate((): ThemePreference | null =>
    JSON.parse(localStorage.getItem('pref_local_settings') ?? '{}').themePreference ?? null);
  const applyPreference = (themePreference: ThemePreference | null) => page.evaluate(preference => {
    const key = 'pref_local_settings';
    const settings = JSON.parse(localStorage.getItem(key) ?? '{}');
    if (preference) settings.themePreference = preference;
    else delete settings.themePreference;
    const newValue = JSON.stringify(settings);
    localStorage.setItem(key, newValue);
    window.dispatchEvent(new StorageEvent('storage', { key, newValue, storageArea: localStorage }));
  }, themePreference);
  const scenarios = [
    {
      themeId: 'classic-light',
      dark: false,
      titlebar: '0 0% 93%',
      active: '0 0% 84%',
      selectedTab: '0 0% 96%',
      inactiveSelectedTab: '0 0% 88%',
      inactiveColor: 'rgb(237, 237, 237)',
      activeColor: 'rgb(214, 214, 214)',
      selectedTabColor: 'rgb(245, 245, 245)',
      inactiveSelectedTabColor: 'rgb(224, 224, 224)',
    },
    {
      themeId: 'colorblind-light',
      dark: false,
      titlebar: '0 0% 93%',
      active: '0 0% 84%',
      selectedTab: '0 0% 96%',
      inactiveSelectedTab: '0 0% 88%',
      inactiveColor: 'rgb(237, 237, 237)',
      activeColor: 'rgb(214, 214, 214)',
      selectedTabColor: 'rgb(245, 245, 245)',
      inactiveSelectedTabColor: 'rgb(224, 224, 224)',
    },
    {
      themeId: 'classic-dark',
      dark: true,
      titlebar: '0 0% 7%',
      active: '0 0% 1%',
      selectedTab: '0 0% 18%',
      inactiveSelectedTab: '0 0% 12%',
      inactiveColor: 'rgb(18, 18, 18)',
      activeColor: 'rgb(3, 3, 3)',
      selectedTabColor: 'rgb(46, 46, 46)',
      inactiveSelectedTabColor: 'rgb(31, 31, 31)',
    },
    {
      themeId: 'colorblind-dark',
      dark: true,
      titlebar: '0 0% 7%',
      active: '0 0% 1%',
      selectedTab: '0 0% 18%',
      inactiveSelectedTab: '0 0% 12%',
      inactiveColor: 'rgb(18, 18, 18)',
      activeColor: 'rgb(3, 3, 3)',
      selectedTabColor: 'rgb(46, 46, 46)',
      inactiveSelectedTabColor: 'rgb(31, 31, 31)',
    },
  ] as const;

  try {
    for (const scenario of scenarios) {
      await applyPreference({ mode: 'fixed', themeId: scenario.themeId });
      await page.waitForFunction(
        ({
          themeId,
          dark,
          expectedFocusedWindowId,
          expectedInactiveWindowId,
          activeColor,
          inactiveColor,
          selectedTabColor,
          inactiveSelectedTabColor,
        }) => {
          const focused = document.querySelector<HTMLElement>(
            `[data-workspace-window-titlebar="${expectedFocusedWindowId}"]`,
          );
          const inactive = document.querySelector<HTMLElement>(
            `[data-workspace-window-titlebar="${expectedInactiveWindowId}"]`,
          );
          const focusedTab = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedFocusedWindowId}"] [role="tab"][aria-selected="true"]`,
          );
          const inactiveTab = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedInactiveWindowId}"] [role="tab"][aria-selected="true"]`,
          );
          return (
            document.documentElement.dataset.theme === themeId &&
            document.documentElement.classList.contains('dark') === dark &&
            focused != null &&
            inactive != null &&
            focusedTab != null &&
            inactiveTab != null &&
            getComputedStyle(focused).backgroundColor === activeColor &&
            getComputedStyle(inactive).backgroundColor === inactiveColor &&
            getComputedStyle(focusedTab).backgroundColor === selectedTabColor &&
            getComputedStyle(inactiveTab).backgroundColor === inactiveSelectedTabColor
          );
        },
        {
          themeId: scenario.themeId,
          dark: scenario.dark,
          expectedFocusedWindowId: focusedWindowId,
          expectedInactiveWindowId: inactiveWindowId,
          activeColor: scenario.activeColor,
          inactiveColor: scenario.inactiveColor,
          selectedTabColor: scenario.selectedTabColor,
          inactiveSelectedTabColor: scenario.inactiveSelectedTabColor,
        },
      );
      const projection = await page.evaluate(
        ({ expectedFocusedWindowId, expectedInactiveWindowId }) => {
          const rootStyle = getComputedStyle(document.documentElement);
          const focused = document.querySelector<HTMLElement>(
            `[data-workspace-window-titlebar="${expectedFocusedWindowId}"]`,
          );
          const inactive = document.querySelector<HTMLElement>(
            `[data-workspace-window-titlebar="${expectedInactiveWindowId}"]`,
          );
          const focusedTab = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedFocusedWindowId}"] [role="tab"][aria-selected="true"]`,
          );
          const inactiveTab = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedInactiveWindowId}"] [role="tab"][aria-selected="true"]`,
          );
          if (!focused || !inactive || !focusedTab || !inactiveTab) {
            throw new Error('Missing workspace chrome projection.');
          }
          return {
            titlebar: rootStyle.getPropertyValue('--workspace-window-titlebar').trim(),
            active: rootStyle.getPropertyValue('--workspace-window-titlebar-active').trim(),
            selectedTab: rootStyle.getPropertyValue('--workspace-window-tab-selected').trim(),
            inactiveSelectedTab: rootStyle
              .getPropertyValue('--workspace-window-tab-selected-inactive')
              .trim(),
            focusedBackground: getComputedStyle(focused).backgroundColor,
            inactiveBackground: getComputedStyle(inactive).backgroundColor,
            selectedTabBackground: getComputedStyle(focusedTab).backgroundColor,
            inactiveSelectedTabBackground: getComputedStyle(inactiveTab).backgroundColor,
            focusRingCount: document.querySelectorAll('[data-workspace-window-focus-ring]').length,
          };
        },
        {
          expectedFocusedWindowId: focusedWindowId,
          expectedInactiveWindowId: inactiveWindowId,
        },
      );
      expect(projection).toEqual({
        titlebar: scenario.titlebar,
        active: scenario.active,
        selectedTab: scenario.selectedTab,
        inactiveSelectedTab: scenario.inactiveSelectedTab,
        focusedBackground: scenario.activeColor,
        inactiveBackground: scenario.inactiveColor,
        selectedTabBackground: scenario.selectedTabColor,
        inactiveSelectedTabBackground: scenario.inactiveSelectedTabColor,
        focusRingCount: 0,
      });
    }
  } finally {
    await applyPreference(originalPreference);
  }
}

async function openFile(page: Page, absolutePath: string): Promise<void> {
  await page.waitForFunction(
    (path) =>
      [...document.querySelectorAll<HTMLElement>('[data-file-tree-row] [role="rowheader"]')].some(
        (element) => element.getAttribute('title') === path,
      ),
    absolutePath,
  );
  await page.evaluate((path) => {
    const header = [
      ...document.querySelectorAll<HTMLElement>('[data-file-tree-row] [role="rowheader"]'),
    ].find((element) => element.getAttribute('title') === path);
    const row = header?.closest<HTMLElement>('[data-file-tree-row]');
    if (!row) throw new Error(`Missing file tree row: ${path}`);
    row.click();
  }, absolutePath);
}

type ChatDropTarget = 'center' | 'right' | 'bottom';

async function verifyComposerDragLayers(page: Page, chatId: string): Promise<void> {
  const source = page.locator(`[data-sidebar-virtual-row="${chatId}"]`);
  const shield = page.locator('[data-workspace-window-drop-layer]').first();
  await source.hover();
  const box = await source.boundingBox();
  if (!box) throw new Error('Missing sidebar drag geometry.');

  await page.mouse.down();
  try {
    await page.mouse.move(box.x + box.width / 2 + 24, box.y + box.height / 2, { steps: 4 });
    await shield.waitFor();
    expect(await page.locator('[data-workspace-window-drop-result]').count()).toBe(0);
    const composer = page.locator('[data-composer] textarea[placeholder="Reply..."]');
    const layers = await composer.evaluate((editor) => {
      const rect = editor.getBoundingClientRect();
      const stack = document.elementsFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
      const layers: string[] = [];
      for (const element of stack) {
        if (element === editor) layers.push('editor');
        else if (element.hasAttribute('data-workspace-window-content')) layers.push('content');
        else if (element.hasAttribute('data-workspace-window-drop-layer')) layers.push('shield');
      }
      return layers;
    });
    expect(layers).toEqual(['shield', 'editor', 'content']);
  } finally {
    await page.keyboard.press('Escape');
    await page.mouse.up();
  }
  await shield.waitFor({ state: 'detached' });
}

async function dragChatToWindow(
  page: Page,
  input: {
    chatId: string;
    windowId: string;
    target?: ChatDropTarget;
    expectedLabel?: string;
    expectBlocked?: boolean;
  },
): Promise<void> {
  const source = page.locator(`[data-sidebar-virtual-row="${input.chatId}"][draggable="true"]`);
  const target = page.locator(`[data-workspace-window-id="${input.windowId}"]`);
  await source.hover();
  const sourceBox = await source.boundingBox();
  const targetBox = await target.boundingBox();
  if (!sourceBox || !targetBox) throw new Error('Missing workspace Chat drag geometry.');

  const sourceX = sourceBox.x + sourceBox.width / 2;
  const sourceY = sourceBox.y + sourceBox.height / 2;
  const targetKind = input.target ?? 'right';
  const targetX = targetBox.x + targetBox.width * (targetKind === 'right' ? 0.7 : 0.5);
  const targetY =
    targetKind === 'bottom'
      ? targetBox.y + targetBox.height - 12
      : targetBox.y + targetBox.height / 2;
  await page.mouse.down();
  try {
    await page.mouse.move(sourceX + 24, sourceY, { steps: 4 });
    await page.mouse.move(targetX, targetY, { steps: 20 });
    await target.locator('[data-workspace-window-drop-layer]').waitFor({ state: 'visible' });
    let expectedLabel = input.expectedLabel;
    if (!expectedLabel) {
      expectedLabel = input.expectBlocked ? 'Too small to split.' : chatDropLabel(targetKind);
    }
    const label = target.getByText(expectedLabel, { exact: true });
    await nudgePointerUntilVisible(
      page,
      label,
      targetX,
      targetY,
      targetKind === 'right' ? -1 : 1,
    );
  } finally {
    await page.mouse.up();
  }
}

async function nudgePointerUntilVisible(
  page: Page,
  label: Locator,
  targetX: number,
  targetY: number,
  nudgeX: number,
): Promise<void> {
  for (let attempt = 0; attempt < MAX_DROP_ZONE_NUDGE_PASSES; attempt += 1) {
    for (const x of [targetX + nudgeX, targetX]) {
      await page.mouse.move(x, targetY);
      let activated = false;
      try {
        await label.waitFor({ state: 'visible', timeout: 500 });
        activated = true;
      } catch (error) {
        if (!(error instanceof Error) || error.name !== 'TimeoutError') throw error;
      }
      if (activated) {
        await page.mouse.move(x, targetY);
        await label.waitFor({ state: 'visible', timeout: 500 });
        return;
      }
    }
  }
  throw new Error(
    `Drop zone label never activated near (${targetX}, ${targetY}) after ${MAX_DROP_ZONE_NUDGE_PASSES} nudge passes.`,
  );
}

async function verifyChatFilesSeparatorGeometry(
  page: Page,
  chatWindowId: string,
  filesWindowId: string,
  pointerMode: 'fine-only' | 'hybrid',
): Promise<void> {
  const resizeHitArea = page
    .getByRole('separator', { name: 'Resize windows' })
    .first()
    .locator('[data-workspace-window-resize-hit-area]');
  const chatContent = page.locator(`[data-workspace-window-content="${chatWindowId}"]`);
  const filesContent = page.locator(`[data-workspace-window-content="${filesWindowId}"]`);
  const composerBody = page.locator('[data-workspace-live-chat-body]');
  const fileViewport = page.locator(
    `[data-workspace-window-id="${filesWindowId}"] [data-file-tree-grid]`,
  );
  const disclosure = page
    .locator(`[data-workspace-window-id="${filesWindowId}"] button.file-tree-disclosure-slot`)
    .first();
  await disclosure.waitFor({ state: 'visible' });
  const [hitAreaBox, chatContentBox, filesContentBox, composerBodyBox, disclosureBox] =
    await Promise.all([
      resizeHitArea.boundingBox(),
      chatContent.boundingBox(),
      filesContent.boundingBox(),
      composerBody.boundingBox(),
      disclosure.boundingBox(),
    ]);
  if (!hitAreaBox || !chatContentBox || !filesContentBox || !composerBodyBox || !disclosureBox) {
    throw new Error('Missing Chat/Files separator geometry.');
  }

  const chatContentRight = chatContentBox.x + chatContentBox.width;
  const hitAreaRight = hitAreaBox.x + hitAreaBox.width;
  if (pointerMode === 'fine-only') {
    expect(Math.abs(chatContentRight - filesContentBox.x)).toBeLessThanOrEqual(1);
    expect(hitAreaBox.width).toBeLessThanOrEqual(6);
    expect(hitAreaBox.x).toBeLessThan(chatContentRight);
    expect(hitAreaRight).toBeGreaterThan(chatContentRight);
  } else {
    expect(Math.abs(filesContentBox.x - chatContentRight - 24)).toBeLessThanOrEqual(1);
    expect(hitAreaBox.width).toBeGreaterThanOrEqual(24);
    expect(Math.abs(hitAreaBox.x - chatContentRight)).toBeLessThanOrEqual(1);
    expect(Math.abs(hitAreaRight - filesContentBox.x)).toBeLessThanOrEqual(1);
  }
  expect(hitAreaRight).toBeLessThan(disclosureBox.x);
  expect(Math.abs(composerBodyBox.x - chatContentBox.x)).toBeLessThanOrEqual(1);
  expect(
    Math.abs(composerBodyBox.x + composerBodyBox.width - chatContentRight),
  ).toBeLessThanOrEqual(1);
  expect(
    await fileViewport.evaluate(
      (element) => getComputedStyle(element, '::-webkit-scrollbar').width,
    ),
  ).toBe('12px');
}

async function verifyChatScrollbarDragDoesNotResizePartition(
  page: Page,
  chatWindowId: string,
): Promise<void> {
  const chatWindow = page.locator(`[data-workspace-window-id="${chatWindowId}"]`);
  const feedContent = chatWindow.locator('[data-chat-feed-content]');
  const viewportSelector =
    `[data-workspace-window-id="${chatWindowId}"] [data-chat-scroll-viewport]`;
  const viewport = page.locator(viewportSelector);
  const scrollbar = chatWindow.locator('[data-chat-feed-scrollbar]');
  const thumb = scrollbar.locator('[data-slot="scroll-area-thumb"]');
  const separator = page.getByRole('separator', { name: 'Resize windows' }).first();
  const resizeHitArea = separator.locator('[data-workspace-window-resize-hit-area]');
  const initialSeparatorRatio = await separator.getAttribute('aria-valuenow');

  await feedContent.evaluate((element) => {
    element.style.minHeight = '2000px';
  });
  try {
    await thumb.waitFor({ state: 'visible' });
    const tray = chatWindow.locator('[data-composer-status-bar]:visible');
    await browserExpect(tray).toBeVisible();
    for (const surface of [viewport, scrollbar]) {
      const box = (await surface.boundingBox())!;
      expect(box.y + box.height).toBeLessThanOrEqual((await tray.boundingBox())!.y + 1);
    }
    await viewport.hover();
    await page.mouse.wheel(0, -100_000);
    await viewport.evaluate((element) => element.scrollTo({ top: 0 }));
    await page.waitForFunction(
      (selector) => document.querySelector<HTMLElement>(selector)?.scrollTop === 0,
      viewportSelector,
    );
    const initialViewportOffset = await viewport.evaluate((element) => element.scrollTop);
    const [thumbBox, hitAreaBox] = await Promise.all([
      thumb.boundingBox(),
      resizeHitArea.boundingBox(),
    ]);
    if (!thumbBox || !hitAreaBox || !initialSeparatorRatio) {
      throw new Error('Missing scrollbar drag geometry.');
    }
    expect(thumbBox.x + thumbBox.width).toBeLessThanOrEqual(hitAreaBox.x + 1);

    const x = thumbBox.x + thumbBox.width / 2;
    const y = thumbBox.y + thumbBox.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x, y + 80, { steps: 5 });
    await page.mouse.up();
    await page.waitForFunction(
      ({ selector, previousOffset }) =>
        (document.querySelector<HTMLElement>(selector)?.scrollTop ?? 0) > previousOffset,
      {
        selector: viewportSelector,
        previousOffset: initialViewportOffset,
      },
    );
    expect(await separator.getAttribute('aria-valuenow')).toBe(initialSeparatorRatio);
  } finally {
    await feedContent.evaluate((element) => {
      element.style.removeProperty('min-height');
    });
    await viewport.evaluate((element) => element.scrollTo({ top: 0 }));
  }
}

function chatDropLabel(target: ChatDropTarget): string {
  switch (target) {
    case 'center':
      return 'Add as tab';
    case 'right':
      return 'Open new window right';
    case 'bottom':
      return 'Open new window below';
  }
}

async function dragWorkspaceTabToWindow(
  page: Page,
  input: {
    sourceWindowId: string;
    surfaceId: string;
    targetWindowId: string;
    target: 'center' | 'right';
    expectedLabel: string;
  },
): Promise<void> {
  const source = page.locator(
    `[id="${input.sourceWindowId}-tab-${input.surfaceId}"][draggable="true"]`,
  );
  const target = page.locator(`[data-workspace-window-id="${input.targetWindowId}"]`);
  await source.hover();
  const sourceBox = await source.boundingBox();
  const targetBox = await target.boundingBox();
  if (!sourceBox || !targetBox) throw new Error('Missing workspace tab drag geometry.');

  const sourceX = sourceBox.x + sourceBox.width / 2;
  const sourceY = sourceBox.y + sourceBox.height / 2;
  const targetX =
    input.target === 'center'
      ? targetBox.x + targetBox.width / 2
      : targetBox.x + targetBox.width - 12;
  const targetY = targetBox.y + targetBox.height / 2;
  await page.mouse.down();
  try {
    await page.mouse.move(sourceX + 24, sourceY, { steps: 4 });
    await page.mouse.move(targetX, targetY, { steps: 20 });
    await target.locator('[data-workspace-window-drop-layer]').waitFor({ state: 'visible' });
    const label = target.getByText(input.expectedLabel, { exact: true });
    await nudgePointerUntilVisible(
      page,
      label,
      targetX,
      targetY,
      input.target === 'right' ? -1 : 1,
    );
  } finally {
    await page.mouse.up();
  }
}

async function workspaceWindowIds(page: Page): Promise<string[]> {
  return page.locator(WINDOW_SELECTOR).evaluateAll((windows) =>
    windows.flatMap((workspaceWindow) => {
      const windowId = workspaceWindow.getAttribute('data-workspace-window-id');
      return windowId ? [windowId] : [];
    }),
  );
}

async function resizeFirstPartition(page: Page): Promise<{ value: string; persisted: string }> {
  await page.waitForFunction(() => localStorage.getItem('workspace_layout_v2') !== null);
  const resizer = page.getByRole('separator', { name: 'Resize windows' }).first();
  const hitArea = resizer.locator('[data-workspace-window-resize-hit-area]');
  const hitAreaBounds = await hitArea.boundingBox();
  const orientation = await resizer.getAttribute('aria-orientation');
  const initialValue = await resizer.getAttribute('aria-valuenow');
  const initialPersisted = await page.evaluate(() => localStorage.getItem('workspace_layout_v2'));
  if (!hitAreaBounds || !initialValue || !initialPersisted) {
    throw new Error('Missing workspace partition resize state.');
  }

  const x = hitAreaBounds.x + hitAreaBounds.width / 2;
  const y = hitAreaBounds.y + hitAreaBounds.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(
    orientation === 'vertical' ? x - 80 : x,
    orientation === 'horizontal' ? y + 80 : y,
    { steps: 10 },
  );
  await page.mouse.up();
  await page.waitForFunction(
    (previousValue) =>
      document
        .querySelector('[role="separator"][aria-label="Resize windows"]')
        ?.getAttribute('aria-valuenow') !== previousValue,
    initialValue,
  );
  const value = await resizer.getAttribute('aria-valuenow');
  if (!value) throw new Error('Workspace partition resize was not committed.');
  await page.waitForFunction((expectedValue) => {
    const raw = localStorage.getItem('workspace_layout_v2');
    if (!raw) return false;
    const visit = (node: unknown): boolean => {
      if (!node || typeof node !== 'object') return false;
      const candidate = node as {
        type?: unknown;
        ratio?: unknown;
        children?: unknown[];
      };
      if (candidate.type !== 'partition') return false;
      if (
        typeof candidate.ratio === 'number' &&
        Math.round(candidate.ratio * 100) === Number(expectedValue)
      )
        return true;
      return candidate.children?.some(visit) ?? false;
    };
    return visit((JSON.parse(raw) as { root?: unknown }).root);
  }, value);
  const persisted = await page.evaluate(() => localStorage.getItem('workspace_layout_v2'));
  if (!persisted || persisted === initialPersisted) {
    throw new Error('Workspace partition resize was not persisted.');
  }
  return { value, persisted };
}

describe('Chromium workspace windows', () => {
  test('retains selected Chat titles before overflowing other tabs', async () => {
    await withChromiumFixture('workspace-active-chat-title', async (fixture, markPhase) => {
      const { page } = fixture;
      await createGitFixture(fixture.integration.dirs.project);
      const chatIds = await Promise.all([
        createChat(fixture, 'Synthetic first conversation with a long title for compact tabs'),
        createChat(fixture, 'Synthetic second conversation with a long title for compact tabs'),
      ]);
      await openChat(fixture, chatIds[0]!);
      const windowId = await page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!windowId) throw new Error('Missing Chat window.');
      const filesWindowId = await canonicalFilesWindowId(page);
      await openWindowTab(page, windowId, 'Open Chat Map');
      await openWindowTab(page, windowId, 'Open Compare');
      const chatSurfaceId = `chat-view:${windowId}`;
      const chatTab = page.locator(`[id="${windowId}-tab-${chatSurfaceId}"]`);
      const tabRail = page.locator(`[data-workspace-window-tabs="${windowId}"]`);
      await chatTab.click();

      markPhase('retaining a truncated Chat title beside two icons');
      await setTabRailWidth(page, windowId, 148);
      await page.waitForFunction((id) => {
        const rail = document.querySelector(`[data-workspace-window-tabs="${id}"]`);
        return (
          rail
            ?.querySelector('[aria-selected="true"]')
            ?.getAttribute('data-workspace-tab-label-mode') === 'truncated' &&
          rail.querySelectorAll('[data-workspace-tab-label-mode="icon-only"]').length === 2
        );
      }, windowId);
      expect(await tabRail.locator('[role="tab"]').count()).toBe(3);
      expect(
        await tabRail.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          const tabs = Array.from(element.querySelectorAll('[role="tab"]'));
          return tabs.every((tab, index) => {
            const rect = tab.getBoundingClientRect();
            const previous = tabs[index - 1]?.getBoundingClientRect();
            return (
              rect.left >= bounds.left &&
              rect.right <= bounds.right + 1 &&
              (!previous || previous.right <= rect.left)
            );
          });
        }),
      ).toBe(true);

      const composer = page.locator('textarea[placeholder="Reply..."]');
      await composer.fill('Synthetic retained draft');
      const composerElement = await composer.elementHandle();
      const composerBounds = await composer.boundingBox();
      const chatTabElement = await chatTab.elementHandle();
      markPhase('switching chats without remounting the composer or title tab');
      for (const chatId of [...chatIds, ...chatIds, ...chatIds]) {
        await page.locator(`[data-sidebar-virtual-row="${chatId}"]`).click();
        await page.waitForFunction(
          ({ id, selectedChat }) =>
            document
              .querySelector(`[id="${id}-tab-chat-view:${id}"]`)
              ?.getAttribute('title')
              ?.endsWith(selectedChat),
          { id: windowId, selectedChat: chatId },
        );
        expect(await chatTab.getAttribute('data-workspace-tab-label-mode')).toBe('truncated');
      }
      await page.locator(`[data-sidebar-virtual-row="${chatIds[0]}"]`).click();
      await page.waitForFunction(
        ({ id, chatId }) =>
          document
            .querySelector(`[data-conversation-panel="chat-view:${id}"]`)
            ?.getAttribute('data-conversation-panel-chat-id') === chatId,
        { id: windowId, chatId: chatIds[0] },
      );
      const panelElement = await conversationPanel(page, windowId).elementHandle();
      markPhase('retaining the selected Chat title and conversation across window activation');
      await page
        .locator(`[data-workspace-window-titlebar="${filesWindowId}"]`)
        .click({ position: { x: 20, y: 3 } });
      await waitForCurrentWorkspaceWindow(page, filesWindowId);
      expect(await chatTab.getAttribute('data-workspace-tab-label-mode')).toBe('truncated');
      await chatTab.click();
      await waitForCurrentWorkspaceWindow(page, windowId);
      expect(await composer.inputValue()).toBe('Synthetic retained draft');
      expect(await composer.boundingBox()).toEqual(composerBounds);
      expect(await composerElement!.evaluate((element) => element.isConnected)).toBe(true);
      expect(await panelElement!.evaluate((element) => element.isConnected)).toBe(true);
      expect(await chatTabElement!.evaluate((element) => element.isConnected)).toBe(true);

      markPhase('overflowing other tabs before sacrificing the Chat title');
      await setTabRailWidth(page, windowId, 88);
      await page.waitForFunction(
        (id) =>
          document.querySelectorAll(`[data-workspace-window-tabs="${id}"] [role="tab"]`).length ===
          1,
        windowId,
      );
      expect(await chatTab.getAttribute('data-workspace-tab-label-mode')).toBe('truncated');
      await page.locator(`[data-workspace-window-menu-trigger="${windowId}"]`).click();
      const hiddenCompare = page.locator('[data-workspace-hidden-tab-id="singleton:git-compare"]');
      await hiddenCompare.waitFor({ state: 'visible' });
      expect(
        await page.locator('[data-workspace-hidden-tab-id="singleton:chat-map"]').count(),
      ).toBe(1);
      await hiddenCompare.click();
      await waitForTabLabelMode(page, windowId, 'icon-only');
      expect(await tabRail.locator('[role="tab"]').count()).toBe(3);
      await chatTab.focus();
      await page.keyboard.press('Enter');
      await page.waitForFunction(
        (id) =>
          document
            .querySelector(`[id="${id}-tab-chat-view:${id}"]`)
            ?.getAttribute('data-workspace-tab-label-mode') === 'truncated',
        windowId,
      );

      markPhase('preserving both menu fallbacks at minimal width');
      await page.locator(`[data-workspace-window-add-trigger="${windowId}"]`).click();
      await page.getByRole('menuitem', { name: 'Git', exact: true }).waitFor();
      await page.keyboard.press('Escape');
      await setTabRailWidth(page, windowId, 20);
      await page.waitForFunction(
        (id) =>
          document.querySelectorAll(`[data-workspace-window-tabs="${id}"] [role="tab"]`).length ===
          0,
        windowId,
      );
      await page.locator(`[data-workspace-window-menu-trigger="${windowId}"]`).click();
      await page.locator(`[data-workspace-hidden-tab-id="${chatSurfaceId}"]`).waitFor();
      await page.keyboard.press('Escape');
      await setTabRailWidth(page, windowId, null);
      await chatTab.waitFor({ state: 'visible' });
      fixture.assertNoBrowserErrors();
    });
  });

  test('keeps full tab titles ahead of adaptive add actions', async () => {
    await withChromiumFixture('workspace-window-adaptive-add-actions', async (fixture) => {
      await fixture.page.setViewportSize({ width: 1440, height: 900 });
      await fixture.page.evaluate(() => {
        document.documentElement.style.fontSize = '20px';
      });
      const chatId = await createChat(fixture, 'workspace-window-adaptive-add-actions');
      await openChat(fixture, chatId);
      await collapseCanonicalFilesWindow(fixture.page);
      const windowId = await fixture.page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!windowId) throw new Error('Missing adaptive-action workspace window.');

      const titlebar = fixture.page.locator(`[data-workspace-window-titlebar="${windowId}"]`);
      const addControls = titlebar.locator(`[data-workspace-window-add-controls="${windowId}"]`);
      const tabViewport = fixture.page.locator(`[data-workspace-window-tabs="${windowId}"]`);
      const selectedTab = tabViewport.getByRole('tab');
      expect(await selectedTab.count()).toBe(1);
      const tabViewportBounds = await tabViewport.boundingBox();
      if (!tabViewportBounds) throw new Error('Missing adaptive-action tab viewport bounds.');
      await tabViewport.click({
        button: 'right',
        position: { x: tabViewportBounds.width - 4, y: tabViewportBounds.height / 2 },
      });
      const tabContextMenu = fixture.page.locator('[data-workspace-window-tab-context-menu]');
      await tabContextMenu.waitFor({ state: 'visible' });
      const composer = fixture.page.locator('textarea[placeholder="Reply..."]');
      await composer.click({ position: { x: 10, y: 8 } });
      await tabContextMenu.waitFor({ state: 'detached' });
      expect(await composer.evaluate((element) => element === document.activeElement)).toBe(true);

      await tabViewport.click({
        button: 'right',
        position: { x: tabViewportBounds.width - 4, y: tabViewportBounds.height / 2 },
      });
      await tabContextMenu.waitFor({ state: 'visible' });
      await fixture.page.keyboard.press('Escape');
      await tabContextMenu.waitFor({ state: 'detached' });
      expect(await selectedTab.evaluate((element) => element === document.activeElement)).toBe(true);

      await selectedTab.focus();
      await fixture.page.keyboard.press('Shift+F10');
      await tabContextMenu.waitFor({ state: 'visible' });
      await fixture.page.keyboard.press('Tab');
      await tabContextMenu.waitFor({ state: 'detached' });
      expect(
        await addControls
          .locator('button')
          .first()
          .evaluate((element) => element === document.activeElement),
      ).toBe(true);

      await selectedTab.focus();
      await fixture.page.keyboard.press('Shift+F10');
      await tabContextMenu.waitFor({ state: 'visible' });
      await fixture.page.getByRole('menuitem', { name: 'Rename', exact: true }).click();
      const renameDialog = fixture.page.locator('[data-slot="dialog-content"]');
      await renameDialog.waitFor({ state: 'visible' });
      expect(
        await renameDialog.evaluate((element) => element.contains(document.activeElement)),
      ).toBe(true);
      await fixture.page.keyboard.press('Escape');
      await renameDialog.waitFor({ state: 'detached' });

      await clickWorkspaceWindowAddAction(fixture.page, 'Open Chat Map', windowId);
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document.querySelectorAll(
            `[data-workspace-window-tabs="${expectedWindowId}"] [role="tab"]`,
          ).length === 2,
        windowId,
      );

      await fixture.page.waitForFunction((expectedWindowId) => {
        const workspaceWindow = document.querySelector<HTMLElement>(
          `[data-workspace-window-id="${expectedWindowId}"]`,
        );
        return (
          workspaceWindow
            ?.querySelector('[data-workspace-window-tabs]')
            ?.getAttribute('data-workspace-tab-label-mode') === 'full' &&
          (workspaceWindow?.querySelectorAll('[data-workspace-window-add-inline]').length ?? 0) > 2
        );
      }, windowId);
      const wideInlineCount = await addControls
        .locator('[data-workspace-window-add-inline]')
        .count();
      expect(wideInlineCount).toBeGreaterThan(2);
      expect(await addControls.locator('[data-workspace-window-add-trigger]').count()).toBe(0);
      expect(
        await addControls.evaluate((element) => {
          const control = element.querySelector<HTMLElement>('button');
          return {
            controlWidth: control?.getBoundingClientRect().width,
            gap: Number.parseFloat(getComputedStyle(element).columnGap),
          };
        }),
      ).toEqual({ controlWidth: 28, gap: 2 });

      await titlebar.evaluate((element) => {
        const header = element as HTMLElement;
        const tabViewport = header.querySelector<HTMLElement>('[data-workspace-window-tabs]');
        const actionControls = header.querySelector<HTMLElement>(
          '[data-workspace-window-add-controls]',
        );
        const measuredTabs = [
          ...header.querySelectorAll<HTMLElement>('[data-window-tab-measure-id]'),
        ];
        if (!tabViewport || !actionControls || measuredTabs.length === 0) {
          throw new Error('Adaptive title-bar measurements are incomplete.');
        }
        const naturalTabWidth = measuredTabs.reduce(
          (width, tab, index) =>
            width +
            tab.getBoundingClientRect().width +
            (index > 0 ? Number.parseFloat(getComputedStyle(tabViewport).columnGap) : 0),
          0,
        );
        const fixedWidth =
          header.getBoundingClientRect().width -
          tabViewport.getBoundingClientRect().width -
          actionControls.getBoundingClientRect().width;
        const inlineButton = actionControls.querySelector<HTMLElement>(
          '[data-workspace-window-add-inline]',
        );
        if (!inlineButton) throw new Error('Adaptive title bar has no inline action to measure.');
        const controlWidth = inlineButton.getBoundingClientRect().width;
        const controlGap = Number.parseFloat(getComputedStyle(actionControls).columnGap);
        const twoInlineActionsAndMenuWidth = controlWidth * 3 + controlGap * 2;
        header.style.width = `${Math.ceil(fixedWidth + naturalTabWidth + twoInlineActionsAndMenuWidth + 1)}px`;
      });
      await fixture.page.waitForFunction((expectedWindowId) => {
        const workspaceWindow = document.querySelector<HTMLElement>(
          `[data-workspace-window-id="${expectedWindowId}"]`,
        );
        return (
          workspaceWindow
            ?.querySelector('[data-workspace-window-tabs]')
            ?.getAttribute('data-workspace-tab-label-mode') === 'full' &&
          workspaceWindow?.querySelectorAll('[data-workspace-window-add-inline]').length === 2 &&
          workspaceWindow?.querySelector('[data-workspace-window-add-trigger]') !== null
        );
      }, windowId);

      const inlineLabels = await addControls
        .locator('[data-workspace-window-add-inline]')
        .evaluateAll((buttons) => buttons.map((button) => button.getAttribute('aria-label')));
      await addControls.locator('[data-workspace-window-add-trigger]').click();
      const menu = fixture.page.locator(`[data-workspace-window-add-menu="${windowId}"]`);
      const menuLabels = await menu
        .getByRole('menuitem')
        .evaluateAll((items) => items.map((item) => item.textContent?.trim() ?? ''));
      expect(menuLabels).toHaveLength(wideInlineCount - 2);
      expect(menuLabels.some((label) => inlineLabels.includes(label))).toBe(false);

      const promotedMenuAction = menu.getByRole('menuitem').first();
      const promotedActionId = await promotedMenuAction.getAttribute(
        'data-workspace-window-add-action',
      );
      if (!promotedActionId) throw new Error('Overflow action has no stable identity.');
      await menu.press('Home');
      expect(
        await promotedMenuAction.evaluate((element) => element === document.activeElement),
      ).toBe(true);
      await titlebar.evaluate((element) => {
        const header = element as HTMLElement;
        header.style.width = `${header.getBoundingClientRect().width + 30}px`;
      });
      await fixture.page.waitForFunction(
        ({ expectedActionId, expectedWindowId }) => {
          const workspaceWindow = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedWindowId}"]`,
          );
          const promotedControl = workspaceWindow?.querySelector<HTMLElement>(
            `[data-workspace-window-add-inline][data-workspace-window-add-action="${expectedActionId}"]`,
          );
          return (
            promotedControl === document.activeElement &&
            workspaceWindow?.querySelectorAll('[data-workspace-window-add-inline]').length === 3 &&
            workspaceWindow?.querySelector('[data-workspace-window-add-trigger]') !== null
          );
        },
        { expectedActionId: promotedActionId, expectedWindowId: windowId },
      );
      await menu.waitFor({ state: 'detached' });
      await fixture.page.evaluate(
        () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())),
      );
      expect(
        await addControls
          .locator(`[data-workspace-window-add-action="${promotedActionId}"]`)
          .evaluate((element) => element === document.activeElement),
      ).toBe(true);

      await titlebar.evaluate((element) => {
        const header = element as HTMLElement;
        header.style.width = `${header.getBoundingClientRect().width - 30}px`;
      });
      await fixture.page.waitForFunction((expectedWindowId) => {
        const workspaceWindow = document.querySelector<HTMLElement>(
          `[data-workspace-window-id="${expectedWindowId}"]`,
        );
        return (
          workspaceWindow?.querySelectorAll('[data-workspace-window-add-inline]').length === 2 &&
          workspaceWindow?.querySelector('[data-workspace-window-add-trigger]') !== null
        );
      }, windowId);
      await addControls.locator('[data-workspace-window-add-trigger]').click();
      const retainedMenuAction = menu.locator('[role="menuitem"]:not([data-disabled])').last();
      const retainedActionId = await retainedMenuAction.getAttribute(
        'data-workspace-window-add-action',
      );
      if (!retainedActionId) throw new Error('Overflow action has no stable identity.');
      await retainedMenuAction.hover({ position: { x: 2, y: 10 } });
      await menu.press('End');
      expect(
        await retainedMenuAction.evaluate((element) => element === document.activeElement),
      ).toBe(true);
      await titlebar.evaluate((element) => {
        const header = element as HTMLElement;
        header.style.width = `${header.getBoundingClientRect().width + 30}px`;
      });
      await fixture.page.waitForFunction(
        ({ expectedActionId, expectedWindowId }) => {
          const workspaceWindow = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedWindowId}"]`,
          );
          const openMenu = [
            ...document.querySelectorAll<HTMLElement>('[data-workspace-window-add-menu]'),
          ].find(
            (element) =>
              element.dataset.workspaceWindowAddMenu === expectedWindowId &&
              element.dataset.state === 'open',
          );
          const retainedAction = openMenu?.querySelector<HTMLElement>(
            `[data-workspace-window-add-action="${expectedActionId}"]`,
          );
          return (
            retainedAction === document.activeElement &&
            workspaceWindow?.querySelectorAll('[data-workspace-window-add-inline]').length === 3 &&
            workspaceWindow?.querySelector('[data-workspace-window-add-trigger]') !== null
          );
        },
        { expectedActionId: retainedActionId, expectedWindowId: windowId },
      );
      await fixture.page.keyboard.press('Escape');
      await menu.waitFor({ state: 'detached' });

      await titlebar.evaluate((element) => (element as HTMLElement).style.removeProperty('width'));
      await fixture.page.waitForFunction(
        ({ expectedCount, expectedWindowId }) => {
          const workspaceWindow = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedWindowId}"]`,
          );
          return (
            workspaceWindow?.querySelectorAll('[data-workspace-window-add-inline]').length ===
              expectedCount &&
            workspaceWindow?.querySelector('[data-workspace-window-add-trigger]') === null
          );
        },
        { expectedCount: wideInlineCount, expectedWindowId: windowId },
      );
      fixture.assertNoBrowserErrors();
    });
  });

  test('keeps sole-tab submenu traversal relative to the selected tab', async () => {
    await withChromiumFixture('workspace-window-sole-tab-submenu-focus', async (fixture) => {
      const chatId = await createChat(fixture, 'workspace-window-sole-tab-submenu-focus');
      await openChat(fixture, chatId);
      await collapseCanonicalFilesWindow(fixture.page);
      const terminalWindowId = await openNewWindow(fixture.page, 'New Terminal');
      const terminalWindow = fixture.page.locator(
        `[data-workspace-window-id="${terminalWindowId}"]`,
      );
      const selectedTab = terminalWindow.getByRole('tab');
      const firstAddControl = terminalWindow
        .locator('[data-workspace-window-add-controls] button')
        .first();
      const contextMenu = fixture.page.locator('[data-workspace-window-tab-context-menu]');

      expect(await selectedTab.count()).toBe(1);
      await selectedTab.focus();
      await fixture.page.keyboard.press('Shift+F10');
      await contextMenu.waitFor({ state: 'visible' });
      await fixture.page.getByRole('menuitem', { name: /Font size/ }).hover();
      const fontSizeOption = fixture.page.getByRole('menuitemradio').first();
      await fontSizeOption.waitFor({ state: 'visible' });
      await fontSizeOption.focus();
      await fixture.page.keyboard.press('Tab');
      await contextMenu.waitFor({ state: 'detached' });
      expect(await firstAddControl.evaluate((element) => element === document.activeElement)).toBe(
        true,
      );

      await selectedTab.focus();
      await fixture.page.keyboard.press('Shift+Tab');
      const previousTabStop = fixture.page.locator(':focus');
      await previousTabStop.evaluate((element) => {
        element.setAttribute('data-sole-tab-previous-focus', '');
      });
      await selectedTab.focus();
      await fixture.page.keyboard.press('Shift+F10');
      await contextMenu.waitFor({ state: 'visible' });
      await fixture.page.getByRole('menuitem', { name: /Font size/ }).hover();
      await fontSizeOption.waitFor({ state: 'visible' });
      await fontSizeOption.focus();
      await fixture.page.keyboard.press('Shift+Tab');
      await contextMenu.waitFor({ state: 'detached' });
      expect(
        await fixture.page
          .locator('[data-sole-tab-previous-focus]')
          .evaluate((element) => element === document.activeElement),
      ).toBe(true);
      fixture.assertNoBrowserErrors();
    }, undefined, { serverEnvironment: { GARCON_TERMINAL_SHELL: '/usr/bin/cat' } });
  });

  test('closes the sole-tab menu on Tab pressed before the menu takes focus', async () => {
    await withChromiumFixture('workspace-window-sole-tab-early-tab', async (fixture) => {
      const chatId = await createChat(fixture, 'workspace-window-sole-tab-early-tab');
      await openChat(fixture, chatId);
      await collapseCanonicalFilesWindow(fixture.page);
      const workspaceWindow = fixture.page.locator('[data-workspace-window-current="true"]');
      const selectedTab = workspaceWindow.getByRole('tab');
      const firstAddControl = workspaceWindow
        .locator('[data-workspace-window-add-controls] button')
        .first();
      const contextMenu = fixture.page.locator('[data-workspace-window-tab-context-menu]');
      expect(await selectedTab.count()).toBe(1);

      const clockStart = Date.now();
      await fixture.page.clock.install({ time: clockStart });
      await fixture.page.clock.pauseAt(clockStart + 1_000);
      await selectedTab.focus();
      await fixture.page.keyboard.press('Shift+F10');
      await contextMenu.waitFor({ state: 'visible' });
      expect(await selectedTab.evaluate((element) => element === document.activeElement)).toBe(
        true,
      );
      await fixture.page.keyboard.press('Tab');
      await fixture.page.clock.runFor(100);
      await contextMenu.waitFor({ state: 'detached' });
      expect(await firstAddControl.evaluate((element) => element === document.activeElement)).toBe(
        true,
      );
      fixture.assertNoBrowserErrors();
    });
  });

  test('hands off a sidebar drag between windows and opens a right split at 70% width', async () => {
    await withChromiumFixture('workspace-sidebar-split', async (fixture, markPhase) => {
      const { page } = fixture;
      await page.setViewportSize({ width: 1920, height: 900 });
      await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'manual' });
      const first = await createChat(fixture, 'original-pane');
      const second = await createChat(fixture, 'new-pane');
      await openChat(fixture, first);
      const originalIds = await workspaceWindowIds(page);
      expect(originalIds).toHaveLength(2);
      const filesId = await canonicalFilesWindowId(page);
      const chatWindowId = originalIds.find((id) => id !== filesId);
      if (!chatWindowId) throw new Error('Missing initial Chat window.');
      const chat = page.locator(`[data-workspace-window-id="${chatWindowId}"]`);
      const files = page.locator(`[data-workspace-window-id="${filesId}"]`);
      const source = page.locator(`[data-sidebar-virtual-row="${second}"]`);
      const peer = page.locator(`[data-sidebar-virtual-row="${first}"]`);
      await source.hover();
      const from = await source.boundingBox();
      const to = await peer.boundingBox();
      const pane = await chat.boundingBox();
      const other = await files.boundingBox();
      if (!from || !to || !pane || !other) throw new Error('Missing sidebar or window geometry.');
      const indicator = page.locator('[data-sidebar-drop-slot="target"]');
      const results = page.locator('[data-workspace-window-drop-result]');
      const right = chat.locator('[data-workspace-window-drop-result="right"]');
      const splitX = pane.x + pane.width / 2;

      markPhase('keeping both windows clear during a sidebar preview');
      await page.mouse.down();
      try {
        const peerX = to.x + to.width / 2;
        const peerY = to.y + to.height * (to.y < from.y ? 0.2 : 0.8);
        await page.mouse.move(peerX, peerY, { steps: 12 });
        await indicator.waitFor();
        await browserExpect(page.locator('[data-sidebar-drop-slot]')).toHaveCount(1);
        const shields = page.locator('[data-workspace-window-drop-layer]');
        await browserExpect(shields).toHaveCount(2);
        await browserExpect(page.locator('[data-workspace-window-drop-layer] > *')).toHaveCount(0);
        for (const shield of await shields.all()) {
          await browserExpect(shield).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
          await browserExpect(shield).toHaveCSS('border-width', '0px');
        }

        markPhase('moving across two windows and returning to the sidebar');
        await page.mouse.move(pane.x + pane.width * 0.85, pane.y + pane.height * 0.2, { steps: 16 });
        await right.waitFor();
        await browserExpect(results).toHaveCount(1);
        await browserExpect(files.locator('[data-workspace-window-drop-layer] > *')).toHaveCount(0);
        await browserExpect(page.locator('[data-sidebar-drop-slot]')).toHaveCount(0);
        await page.mouse.move(other.x + other.width / 2, other.y + other.height / 2, { steps: 16 });
        await files.locator('[data-workspace-window-drop-result="center"]').waitFor();
        await browserExpect(results).toHaveCount(1);
        await browserExpect(chat.locator('[data-workspace-window-drop-layer] > *')).toHaveCount(0);
        await page.mouse.move(peerX, peerY, { steps: 16 });
        await indicator.waitFor();
        await browserExpect(page.locator('[data-sidebar-drop-slot]')).toHaveCount(1);
        await browserExpect(results).toHaveCount(0);

        markPhase('previewing the right half inside the widened split area');
        await page.mouse.move(pane.x + pane.width * 0.7, pane.y + pane.height / 2, { steps: 16 });
        await browserExpect(right).toHaveText('Open new window right');
        await browserExpect.poll(async () => (await right.boundingBox())?.x).toBeCloseTo(splitX, 0);
        const preview = await right.boundingBox();
        if (!preview) throw new Error('Missing right split preview.');
        expect(Math.abs(preview.x + preview.width - (pane.x + pane.width))).toBeLessThanOrEqual(8);
      } finally {
        await page.mouse.up();
      }

      await browserExpect(page.locator(WINDOW_SELECTOR)).toHaveCount(3);
      const addedId = (await workspaceWindowIds(page)).find((id) => !originalIds.includes(id));
      if (!addedId) throw new Error('Missing new Chat window.');
      await conversationPanel(page, addedId).getByText('echo:new-pane', { exact: true }).waitFor();
      const added = await page.locator(`[data-workspace-window-id="${addedId}"]`).boundingBox();
      if (!added) throw new Error('Missing new Chat geometry.');
      expect(Math.abs(added.x - splitX)).toBeLessThanOrEqual(1);
      expect(added.y).toBe(pane.y);
      await browserExpect(results).toHaveCount(0);
    });
  });

  test('drags Chat onto any window, enforces split geometry, and persists pointer resizing', async () => {
    await withChromiumFixture('workspace-window-native-dnd-resize', async (fixture, markPhase) => {
      await fixture.page.setViewportSize({ width: 1440, height: 900 });
      await createGitFixture(fixture.integration.dirs.project);
      await mkdir(join(fixture.integration.dirs.project, 'src'));
      await writeFile(
        join(fixture.integration.dirs.project, 'src', 'workspace.ts'),
        'export const workspace = true;\n',
        'utf8',
      );
      markPhase('creating source chats');
      const chatA = await createChat(
        fixture,
        'workspace-window-chat-a-with-a-deliberately-long-title-for-tab-measurement',
      );
      const chatB = await createChat(fixture, 'workspace-window-chat-b');
      const chatC = await createChat(fixture, 'workspace-window-chat-c');
      const chatD = await createChat(fixture, 'workspace-window-chat-d');
      await openChat(fixture, chatA);
      await fixture.page.locator('.workspace-host-region').waitFor();
      expect(
        await fixture.page
          .locator('.workspace-host-region')
          .evaluate((element) => element.getBoundingClientRect().width),
      ).toBe(1120);
      await fixture.page
        .locator(`[data-sidebar-virtual-row="${chatB}"]`)
        .waitFor({ state: 'visible' });
      const chatWindowId = await fixture.page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!chatWindowId) throw new Error('Missing initial Chat window.');
      const filesWindowId = await canonicalFilesWindowId(fixture.page);
      markPhase('keeping the composer visible during a sidebar drag');
      await verifyComposerDragLayers(fixture.page, chatB);
      markPhase('verifying canonical separator geometry');
      await verifyChatFilesSeparatorGeometry(
        fixture.page,
        chatWindowId,
        filesWindowId,
        'fine-only',
      );
      expect(await fixture.page.locator('[data-workspace-window-focus-ring]').count()).toBe(0);
      expect(
        await fixture.page
          .locator(`[data-workspace-window-add-controls="${chatWindowId}"]`)
          .count(),
      ).toBe(1);
      expect(
        await fixture.page
          .locator(`[data-workspace-window-menu-trigger="${chatWindowId}"]`)
          .count(),
      ).toBe(1);
      const oneChatTab = fixture.page.locator(
        `[id="${chatWindowId}-tab-chat-view:${chatWindowId}"]`,
      );
      expect(await oneChatTab.getAttribute('draggable')).toBe('true');
      expect(
        await fixture.page
          .locator(`[data-workspace-window-titlebar="${chatWindowId}"]`)
          .evaluate((element) => element.getBoundingClientRect().height),
      ).toBe(40);
      expect(await fixture.page.locator('[data-workspace-window-close]').count()).toBe(2);

      markPhase('verifying adaptive labels and Chat tab actions');
      await openWindowTab(fixture.page, chatWindowId, 'Open Compare');
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') === 'singleton:git-compare',
        chatWindowId,
      );
      await fixture.page.locator(`[data-workspace-window-menu-trigger="${chatWindowId}"]`).click();
      expect(
        await fixture.page.getByRole('menuitem', { name: 'New Terminal', exact: true }).count(),
      ).toBe(0);
      for (const label of [
        'Move tab left',
        'Move tab right',
        'Move to new window left',
        'Move to new window right',
        'Move to new window above',
        'Move to new window below',
      ]) {
        await fixture.page.getByRole('menuitem', { name: label, exact: true }).waitFor();
      }
      expect(
        await fixture.page
          .locator(`[data-workspace-window-menu="${chatWindowId}"]`)
          .locator('[data-workspace-window-tab-action]')
          .evaluateAll((items) =>
            items.map((item) => item.getAttribute('data-workspace-window-tab-action')),
          ),
      ).toEqual([
        'move-left',
        'move-right',
        'move-to-window',
        'move-new-left',
        'move-new-right',
        'move-new-top',
        'move-new-bottom',
        'close-other-tabs',
        'close-other-windows',
        'close-tab',
      ]);
      expect(
        await fixture.page
          .locator(
            `[data-workspace-window-menu="${chatWindowId}"] [data-workspace-window-tab-action="close-tab"]`,
          )
          .getAttribute('data-variant'),
      ).toBe('default');
      expect(
        await fixture.page.locator('[data-workspace-window-tab-actions-separator]').count(),
      ).toBe(1);
      await fixture.page.keyboard.press('Escape');
      await fixture.page.getByRole('separator', { name: 'Resize windows' }).first().focus();
      for (let step = 0; step < 8; step += 1) {
        await fixture.page.keyboard.press('ArrowRight');
      }
      await verifyAdaptiveTabLabels(fixture.page, chatWindowId);
      const movedChatWindowId = await openChatTabBelow(
        fixture.page,
        chatWindowId,
        'echo:workspace-window-chat-a-with-a-deliberately-long-title-for-tab-measurement',
      );
      expect(await fixture.page.locator(WINDOW_SELECTOR).count()).toBe(3);

      markPhase('opening a non-Chat target window');
      await fixture.page
        .locator(`[data-workspace-window-id="${filesWindowId}"]`)
        .waitFor({ state: 'visible' });
      expect(await fixture.page.locator(WINDOW_SELECTOR).count()).toBe(3);

      markPhase('focusing a one-tab Chat without shrinking its tab bar');
      const inactiveTitleBarHeight = await fixture.page
        .locator(`[data-workspace-window-titlebar="${movedChatWindowId}"]`)
        .evaluate((element) => element.getBoundingClientRect().height);
      expect(inactiveTitleBarHeight).toBe(40);
      await fixture.page
        .locator(`[data-workspace-window-titlebar="${movedChatWindowId}"]`)
        .click({ position: { x: 3, y: 3 } });
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-current') === 'true',
        movedChatWindowId,
      );
      await fixture.page.waitForFunction((expectedWindowId) => {
        const composer = document.querySelector<HTMLTextAreaElement>(
          `[data-workspace-live-chat-body][data-workspace-surface-id="chat-view:${expectedWindowId}"] textarea[placeholder="Reply..."]`,
        );
        return composer !== null && document.activeElement === composer;
      }, movedChatWindowId);
      const focusedChatGeometry = await fixture.page.evaluate((expectedWindowId) => {
        const titleBar = document.querySelector<HTMLElement>(
          `[data-workspace-window-titlebar="${expectedWindowId}"]`,
        );
        const liveChatBody = document.querySelector<HTMLElement>('[data-workspace-live-chat-body]');
        if (!titleBar || !liveChatBody) throw new Error('Missing focused Chat geometry.');
        const titleBarRect = titleBar.getBoundingClientRect();
        const liveChatRect = liveChatBody.getBoundingClientRect();
        return {
          titleBarHeight: titleBarRect.height,
          liveChatTopDelta: liveChatRect.top - titleBarRect.bottom,
        };
      }, movedChatWindowId);
      expect(focusedChatGeometry.titleBarHeight).toBe(40);
      expect(Math.abs(focusedChatGeometry.liveChatTopDelta)).toBeLessThan(0.5);

      markPhase('adding a sidebar Chat to a Chat-less window center');
      await dragChatToWindow(fixture.page, {
        chatId: chatB,
        windowId: filesWindowId,
        target: 'center',
        expectedLabel: 'Add as tab',
      });
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document.querySelectorAll('[data-workspace-window-id]').length === 3 &&
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') ===
            `chat-view:${expectedWindowId}`,
        filesWindowId,
      );
      await conversationPanel(fixture.page, filesWindowId)
        .getByText('echo:workspace-window-chat-b', { exact: true })
        .waitFor();

      markPhase('reusing an existing Chat from an occupied center drop');
      await fixture.page.evaluate(() => {
        const key = 'pref_local_settings';
        const settings = JSON.parse(localStorage.getItem(key) ?? '{}');
        const newValue = JSON.stringify({ ...settings, swapDraggedOpenChats: false });
        localStorage.setItem(key, newValue);
        window.dispatchEvent(new StorageEvent('storage', { key, newValue, storageArea: localStorage }));
      });
      await dragChatToWindow(fixture.page, {
        chatId: chatA,
        windowId: filesWindowId,
        target: 'center',
        expectedLabel: 'Show existing chat',
      });
      await fixture.page.waitForFunction(
        ({ expectedWindowId, unchangedWindowId }) =>
          document
            .querySelector('[data-workspace-window-current="true"]')
            ?.getAttribute('data-workspace-window-id') === expectedWindowId &&
          document
            .querySelector(`[data-workspace-window-id="${unchangedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') ===
            `chat-view:${unchangedWindowId}`,
        { expectedWindowId: movedChatWindowId, unchangedWindowId: filesWindowId },
      );
      await conversationPanel(fixture.page, movedChatWindowId)
        .getByText(
          'echo:workspace-window-chat-a-with-a-deliberately-long-title-for-tab-measurement',
          { exact: true },
        )
        .waitFor();

      markPhase('dragging a sole Chat tab into an occupied window');
      await dragWorkspaceTabToWindow(fixture.page, {
        sourceWindowId: movedChatWindowId,
        surfaceId: `chat-view:${movedChatWindowId}`,
        targetWindowId: filesWindowId,
        target: 'center',
        expectedLabel: 'Replace existing chat',
      });
      await fixture.page.waitForFunction(
        ({ removedWindowId, destinationWindowId }) =>
          document.querySelectorAll('[data-workspace-window-id]').length === 2 &&
          !document.querySelector(`[data-workspace-window-id="${removedWindowId}"]`) &&
          document
            .querySelector(`[data-workspace-window-id="${destinationWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') ===
            `chat-view:${destinationWindowId}`,
        {
          removedWindowId: movedChatWindowId,
          destinationWindowId: filesWindowId,
        },
      );
      await conversationPanel(fixture.page, filesWindowId)
        .getByText(
          'echo:workspace-window-chat-a-with-a-deliberately-long-title-for-tab-measurement',
          { exact: true },
        )
        .waitFor();

      markPhase('moving the Chat tab to a new adjacent window');
      const beforeEdgeMoveWindowIds = new Set(await workspaceWindowIds(fixture.page));
      await dragWorkspaceTabToWindow(fixture.page, {
        sourceWindowId: filesWindowId,
        surfaceId: `chat-view:${filesWindowId}`,
        targetWindowId: chatWindowId,
        target: 'right',
        expectedLabel: 'Open new window right',
      });
      await fixture.page.waitForFunction(
        ({ sourceWindowId, expectedSourceSurface }) =>
          document.querySelectorAll('[data-workspace-window-id]').length === 3 &&
          document
            .querySelector(`[data-workspace-window-id="${sourceWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') === expectedSourceSurface,
        {
          sourceWindowId: filesWindowId,
          expectedSourceSurface: 'singleton:files',
        },
      );
      const edgeChatWindowId = (await workspaceWindowIds(fixture.page)).find(
        (windowId) => !beforeEdgeMoveWindowIds.has(windowId),
      );
      if (!edgeChatWindowId) throw new Error('Chat tab edge drag did not create a window.');
      expect(
        await fixture.page
          .locator(`[data-workspace-window-id="${filesWindowId}"]`)
          .getAttribute('data-workspace-window-active-surface'),
      ).toBe('singleton:files');

      markPhase('opening a fourth window with an unassigned sidebar Chat');
      await dragChatToWindow(fixture.page, {
        chatId: chatC,
        windowId: edgeChatWindowId,
        target: 'bottom',
      });
      await fixture.page.waitForFunction(
        () => document.querySelectorAll('[data-workspace-window-id]').length === 4,
      );

      markPhase('verifying separator geometry and focused-window treatment');
      await openWindowTab(fixture.page, filesWindowId, 'Open History');
      await openWindowTab(fixture.page, chatWindowId, 'Open Workbench');
      await verifySeparators(fixture.page);
      await verifyFocusedWindow(fixture.page, filesWindowId, chatWindowId);
      await verifyWorkspaceChromeThemes(fixture.page, filesWindowId, chatWindowId);

      markPhase('resizing and restoring the partition');
      const resized = await resizeFirstPartition(fixture.page);
      await fixture.page.reload({ waitUntil: 'domcontentloaded' });
      await fixture.page.waitForFunction(
        () => document.querySelectorAll('[data-workspace-window-id]').length === 4,
      );
      expect(await fixture.page.evaluate(() => localStorage.getItem('workspace_layout_v2'))).toBe(
        resized.persisted,
      );
      expect(
        await fixture.page
          .getByRole('separator', { name: 'Resize windows' })
          .first()
          .getAttribute('aria-valuenow'),
      ).toBe(resized.value);

      markPhase('keeping sidebar Chat center placement available at four windows');
      expect(await fixture.page.locator(WINDOW_SELECTOR).count()).toBe(4);
      await dragChatToWindow(fixture.page, {
        chatId: chatB,
        windowId: filesWindowId,
        target: 'center',
        expectedLabel: 'Add as tab',
      });
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document.querySelectorAll('[data-workspace-window-id]').length === 4 &&
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') ===
            `chat-view:${expectedWindowId}`,
        filesWindowId,
      );

      markPhase('blocking Chat edge drag when the target is too small');
      await dragChatToWindow(fixture.page, {
        chatId: chatD,
        windowId: filesWindowId,
        expectBlocked: true,
      });
      expect(await fixture.page.locator(WINDOW_SELECTOR).count()).toBe(4);
      expect(await fixture.page.locator('[data-workspace-new-window-menu]').count()).toBe(0);

      fixture.assertNoBrowserErrors();
    });
  });

  test.each([
    { retain: false, hiddenSource: false },
    { retain: true, hiddenSource: false },
    { retain: false, hiddenSource: true },
    { retain: true, hiddenSource: true },
  ])(
    'swaps open sidebar Chats while retaining drafts, attachments, reading positions, and layout: %j',
    async ({ retain, hiddenSource }) => {
      await withChromiumFixture(
        `workspace-chat-swap-${retain}-${hiddenSource}`,
        async (fixture, markPhase) => {
          const { page } = fixture;
          await fixture.context.addInitScript(seedLocalSettings, {
            combineToolUseMessages: retain,
          });
          const content = (label: string) =>
            `${label} ${'Synthetic wrapping transcript content. '.repeat(100)}`;
          const waitForEcho = (windowId: string, label: string) =>
            conversationPanel(page, windowId)
              .getByText(`echo:${content(label)}`, { exact: true })
              .waitFor();
          const attachmentButton = (name: string) =>
            page.getByRole('button', { name: `Remove attachment ${name}`, exact: true });
          const chatA = await createChat(fixture, content('swap-a'));
          const chatB = await createChat(fixture, content('swap-b'));
          await openChat(fixture, chatA);
          const source = await page
            .locator('[data-workspace-window-current="true"]')
            .getAttribute('data-workspace-window-id');
          if (!source) throw new Error('Missing source Chat window');
          const destination = await canonicalFilesWindowId(page);
          const composer = page.locator('textarea[placeholder="Reply..."]');
          await composer.fill('Synthetic draft A');
          const attachments = page.locator('[data-composer] input[type="file"]');
          await attachments.setInputFiles({
            name: 'draft-a.md',
            mimeType: 'text/markdown',
            buffer: Buffer.from('Synthetic attachment A'),
          });
          await attachmentButton('draft-a.md').waitFor();
          const composerElement = await composer.elementHandle();
          await dragChatToWindow(page, {
            chatId: chatB,
            windowId: destination,
            target: 'center',
            expectedLabel: 'Add as tab',
          });
          await waitForEcho(destination, 'swap-b');
          await composer.fill('Synthetic draft B');
          await attachments.setInputFiles({
            name: 'draft-b.md',
            mimeType: 'text/markdown',
            buffer: Buffer.from('Synthetic attachment B'),
          });
          await attachmentButton('draft-b.md').waitFor();
          const viewport = (windowId: string) =>
            conversationPanel(page, windowId).locator('[data-chat-scroll-viewport]');
          await viewport(source).evaluate((element) => {
            element.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 1 }));
            element.scrollTop = element.scrollHeight;
            element.dispatchEvent(new Event('scroll'));
          });
          await viewport(destination).evaluate((element) => {
            element.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1 }));
            element.scrollTop = 180;
            element.dispatchEvent(new Event('scroll'));
          });
          await page.waitForFunction((id) => {
            const element = document.querySelector<HTMLElement>(
              `[data-conversation-panel="chat-view:${id}"] [data-chat-scroll-viewport]`,
            );
            return element?.scrollTop === 180 && element.dataset.chatPinnedToBottom === 'false';
          }, destination);
          const reading = await viewport(destination).evaluate((element) => {
            const row = [...element.querySelectorAll<HTMLElement>('[data-chat-row-id]')].find(
              (item) => item.getBoundingClientRect().bottom > element.getBoundingClientRect().top,
            );
            if (!row) throw new Error('Missing reading anchor');
            return {
              rowId: row.dataset.chatRowId!,
              offset: row.getBoundingClientRect().top - element.getBoundingClientRect().top,
            };
          });
          expect(reading.offset).toBeLessThan(-3);

          if (hiddenSource) {
            await openWindowTab(page, source, 'Open Chat Map');
            await conversationPanel(page, source).waitFor({ state: 'hidden' });
          }
          const sourceWindow = page.locator(`[data-workspace-window-id="${source}"]`);
          const sourceTabIds = await sourceWindow
            .getByRole('tab')
            .evaluateAll((tabs) => tabs.map((tab) => tab.id));

          markPhase('swapping two populated Chat windows');
          await dragChatToWindow(page, {
            chatId: chatA,
            windowId: destination,
            target: 'center',
            expectedLabel: 'Swap chats',
          });
          await waitForCurrentWorkspaceWindow(page, destination);
          await waitForEcho(destination, 'swap-a');
          if (hiddenSource) {
            markPhase('repeatedly swapping the hidden Chat without revealing its tab');
            for (const [chatId, marker, draft] of [
              [chatB, 'swap-b', 'Synthetic draft B'],
              [chatA, 'swap-a', 'Synthetic draft A'],
            ]) {
              expect(await sourceWindow.getAttribute('data-workspace-window-active-surface')).toBe(
                'singleton:chat-map',
              );
              await dragChatToWindow(page, {
                chatId,
                windowId: destination,
                target: 'center',
                expectedLabel: 'Swap chats',
              });
              await waitForEcho(destination, marker);
              if (chatId === chatB) await waitForChatReadingPosition(page, destination, reading);
              expect(await composer.inputValue()).toBe(draft);
              expect(await composerElement!.evaluate((element) => element.isConnected)).toBe(true);
            }
            expect(await sourceWindow.getAttribute('data-workspace-window-active-surface')).toBe(
              'singleton:chat-map',
            );
            await page.locator(`[id="${source}-tab-chat-view:${source}"]`).click();
            await waitForEcho(source, 'swap-b');
            await page
              .locator(`[data-workspace-window-titlebar="${destination}"]`)
              .click({ position: { x: 3, y: 3 } });
            await waitForCurrentWorkspaceWindow(page, destination);
          }
          await waitForEcho(source, 'swap-b');
          expect(await composer.inputValue()).toBe('Synthetic draft A');
          expect(await composerElement!.evaluate((element) => element.isConnected)).toBe(true);
          await attachmentButton('draft-a.md').waitFor();
          expect(await attachmentButton('draft-b.md').count()).toBe(0);
          expect(
            await sourceWindow.getByRole('tab').evaluateAll((tabs) => tabs.map((tab) => tab.id)),
          ).toEqual(sourceTabIds);
          await waitForChatReadingPosition(page, source, reading);
          await page.waitForFunction((id) => {
            const element = document.querySelector<HTMLElement>(
              `[data-conversation-panel="chat-view:${id}"] [data-chat-scroll-viewport]`,
            );
            return element && element.scrollHeight - element.clientHeight - element.scrollTop <= 1;
          }, destination);

          markPhase('switching focus without remounting the composer or mixing drafts');
          for (const [windowId, draft, attachment, otherAttachment] of [
            [source, 'Synthetic draft B', 'draft-b.md', 'draft-a.md'],
            [destination, 'Synthetic draft A', 'draft-a.md', 'draft-b.md'],
            [source, 'Synthetic draft B', 'draft-b.md', 'draft-a.md'],
          ]) {
            await page
              .locator(`[data-workspace-window-titlebar="${windowId}"]`)
              .click({ position: { x: 3, y: 3 } });
            await waitForCurrentWorkspaceWindow(page, windowId);
            expect(await composer.inputValue()).toBe(draft);
            expect(await composerElement!.evaluate((element) => element.isConnected)).toBe(true);
            await attachmentButton(attachment).waitFor();
            expect(await attachmentButton(otherAttachment).count()).toBe(0);
          }
          markPhase('restoring the swapped layout after reload');
          await page.waitForFunction(
            ({ source, destination, chatA, chatB }) => {
              const layout: PersistedWorkspaceLayoutV2 | null = JSON.parse(
                localStorage.getItem('workspace_layout_v2') ?? 'null',
              );
              const pending = layout ? [layout.root] : [];
              const assignments = new Map<string, string | null>();
              for (const item of pending) {
                if (item.type === 'partition') pending.push(...item.children);
                else
                  assignments.set(
                    item.id,
                    item.order.find((surface) => surface.type === 'chat')?.chatId ?? null,
                  );
              }
              return assignments.get(source) === chatB && assignments.get(destination) === chatA;
            },
            { source, destination, chatA, chatB },
          );
          await page.reload({ waitUntil: 'domcontentloaded' });
          await waitForEcho(source, 'swap-b');
          await waitForEcho(destination, 'swap-a');
          expect(await page.locator(WINDOW_SELECTOR).count()).toBe(2);
          fixture.assertNoBrowserErrors();
        },
      );
    },
  );

  test('protects split scrollbars on hybrid-pointer desktops', async () => {
    const browser = await chromium.launch({
      headless: true,
      args: [HYBRID_POINTER_BLINK_SETTINGS],
    });
    try {
      await withChromiumFixture(
        'workspace-window-hybrid-pointer-resize',
        async (fixture, markPhase) => {
          await fixture.page.setViewportSize({ width: 1440, height: 900 });
          await mkdir(join(fixture.integration.dirs.project, 'src'));
          await writeFile(
            join(fixture.integration.dirs.project, 'src', 'workspace.ts'),
            'export const workspace = true;\n',
            'utf8',
          );
          const chatId = await createChat(fixture, 'workspace-window-hybrid-pointer');
          await openChat(fixture, chatId);
          const chatWindowId = await fixture.page
            .locator('[data-workspace-window-current="true"]')
            .getAttribute('data-workspace-window-id');
          if (!chatWindowId) throw new Error('Missing hybrid-pointer Chat window.');
          const filesWindowId = await canonicalFilesWindowId(fixture.page);

          markPhase('verifying hybrid pointer capabilities');
          expect(
            await fixture.page.evaluate(() => ({
              primaryFine: matchMedia('(pointer: fine)').matches,
              availableFine: matchMedia('(any-pointer: fine)').matches,
              availableCoarse: matchMedia('(any-pointer: coarse)').matches,
            })),
          ).toEqual({ primaryFine: true, availableFine: true, availableCoarse: true });

          markPhase('verifying protected separator and scrollbar drag');
          await verifyChatFilesSeparatorGeometry(
            fixture.page,
            chatWindowId,
            filesWindowId,
            'hybrid',
          );
          await verifyChatScrollbarDragDoesNotResizePartition(fixture.page, chatWindowId);
          fixture.assertNoBrowserErrors();
        },
        undefined,
        {},
        browser,
      );
    } finally {
      await closeChromiumBrowser(browser);
    }
  });

  test('closes only sibling tabs from the window menu', async () => {
    await withChromiumFixture('workspace-close-other-tabs', async (fixture) => {
      const { page } = fixture;
      await createGitFixture(fixture.integration.dirs.project);
      await openChat(fixture, await createChat(fixture, 'Synthetic close-other-tabs fixture'));
      const windowId = await page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!windowId) throw new Error('Missing Chat window');
      const filesWindowId = await canonicalFilesWindowId(page);
      const tabs = page.locator(`[data-workspace-window-tabs="${windowId}"] [role="tab"]`);
      const trigger = page.locator(`[data-workspace-window-menu-trigger="${windowId}"]`);
      const action = page.getByRole('menuitem', { name: 'Close all other tabs', exact: true });
      await openWindowTab(page, windowId, 'Open Chat Map');
      await openWindowTab(page, windowId, 'Open Compare');
      await browserExpect(tabs).toHaveCount(3);
      await page.locator(`[id="${windowId}-tab-chat-view:${windowId}"]`).click();
      await trigger.click();
      await action.click();
      await browserExpect(tabs).toHaveCount(1);
      await browserExpect(tabs).toHaveAttribute('id', `${windowId}-tab-chat-view:${windowId}`);
      expect(await canonicalFilesWindowId(page)).toBe(filesWindowId);
      await trigger.click();
      await browserExpect(action).toBeDisabled();
      fixture.assertNoBrowserErrors();
    });
  });

  test('closes all other windows from the menu and persists the kept window', async () => {
    await withChromiumFixture('workspace-close-other-windows', async (fixture) => {
      const { page } = fixture;
      await page.setViewportSize({ width: 1600, height: 900 });
      await createGitFixture(fixture.integration.dirs.project);
      const chatId = await createChat(fixture, 'Synthetic close-other-windows fixture');
      await openChat(fixture, chatId);
      const keptWindowId = await page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!keptWindowId) throw new Error('Missing kept window');
      await page
        .locator('textarea[placeholder="Reply..."]')
        .fill('Retained window draft');
      await page.keyboard.press('Control+p');
      await page.getByRole('combobox').fill('Switch to Git');
      await page.getByRole('option', { name: /^Switch to Git/ }).click();
      await page.waitForFunction(
        () => document.querySelectorAll('[data-workspace-window-id]').length === 3,
      );
      await page
        .locator(`[data-workspace-window-menu-trigger="${keptWindowId}"]`)
        .click();
      const action = page.getByRole('menuitem', {
        name: 'Close all other windows',
        exact: true,
      });
      expect(
        await action.evaluate((element) =>
          element.previousElementSibling?.getAttribute(
            'data-workspace-window-tab-action',
          ),
        ),
      ).toBe('close-other-tabs');
      await action.click();
      await page.waitForFunction(
        () => document.querySelectorAll('[data-workspace-window-id]').length === 1,
      );
      expect(
        await page
          .locator('[data-workspace-window-current="true"]')
          .getAttribute('data-workspace-window-id'),
      ).toBe(keptWindowId);
      expect(await page.locator('textarea[placeholder="Reply..."]').inputValue()).toBe(
        'Retained window draft',
      );
      await page.waitForFunction(() => {
        const raw = localStorage.getItem('workspace_layout_v2');
        return raw !== null && JSON.parse(raw).root.type === 'window';
      });
      await page.reload({ waitUntil: 'domcontentloaded' });
      await page.locator('[data-workspace-window-id]').waitFor();
      expect(await page.locator('[data-workspace-window-id]').count()).toBe(1);
      expect(
        await page
          .locator('[data-workspace-window-id]')
          .getAttribute('data-workspace-window-id'),
      ).toBe(keptWindowId);
      await page
        .locator(`[data-workspace-window-menu-trigger="${keptWindowId}"]`)
        .click();
      expect(
        await page
          .getByRole('menuitem', { name: 'Close all other windows', exact: true })
          .getAttribute('aria-disabled'),
      ).toBe('true');
      fixture.assertNoBrowserErrors();
    });
  });

  test('merges undersized windows and persists the surviving layout without moving focus', async () => {
    await withChromiumFixture('workspace-window-pruning', async (fixture, markPhase) => {
      const { page } = fixture;
      await page.setViewportSize({ width: 1600, height: 900 });
      await createGitFixture(fixture.integration.dirs.project);
      const chatId = await createChat(fixture, 'synthetic-pruning-chat');
      await openChat(fixture, chatId);
      const current = page.locator('[data-workspace-window-current="true"]');
      const id = await current.getAttribute('data-workspace-window-id');
      await current.evaluate((element) =>
        element.setAttribute('data-pruning-survivor', 'true'),
      );
      const composer = page.locator('textarea[placeholder="Reply..."]');
      await composer.fill('Synthetic draft retained after pruning');
      const filesId = await canonicalFilesWindowId(page);
      markPhase('merging after resize settles');
      await page.setViewportSize({ width: 800, height: 900 });
      await page.waitForFunction(
        () => document.querySelectorAll('[data-workspace-window-id]').length === 1,
      );
      expect(await current.getAttribute('data-workspace-window-id')).toBe(id);
      expect(await current.getAttribute('data-pruning-survivor')).toBe('true');
      expect(await composer.inputValue()).toBe('Synthetic draft retained after pruning');
      expect(
        await composer.evaluate((element) => document.activeElement === element),
      ).toBe(true);
      expect(
        await page.locator('[data-workspace-window-id="' + filesId + '"]').count(),
      ).toBe(0);
      expect(await page.getByRole('tab', { name: 'Files', exact: true }).count()).toBe(1);
      expect(await page.locator('[data-workspace-compact-switcher]').count()).toBe(0);
      expect(await page.getByRole('separator', { name: 'Resize windows' }).count()).toBe(
        0,
      );
      await page.waitForFunction(() => {
        const raw = localStorage.getItem('workspace_layout_v2');
        return raw !== null && JSON.parse(raw).root.type === 'window';
      });
      markPhase('growing and reloading do not recreate windows');
      await page.setViewportSize({ width: 1600, height: 900 });
      await page.reload({ waitUntil: 'domcontentloaded' });
      await page.locator('[data-workspace-window-id]').waitFor();
      expect(await page.locator('[data-workspace-window-id]').count()).toBe(1);
      expect(
        await page
          .locator('[data-workspace-window-id]')
          .getAttribute('data-workspace-window-id'),
      ).toBe(id);
      fixture.assertNoBrowserErrors();
    });
  });

  test('moves the last Chat into the current Files window without losing its draft', async () => {
    await withChromiumFixture(
      'workspace-window-pruning-chat-transfer',
      async (fixture) => {
        const { page } = fixture;
        await page.setViewportSize({ width: 1600, height: 900 });
        await createGitFixture(fixture.integration.dirs.project);
        const chatId = await createChat(fixture, 'synthetic-pruning-transfer-chat');
        await openChat(fixture, chatId);
        await page
          .locator('textarea[placeholder="Reply..."]')
          .fill('Draft survives Chat transfer');
        const filesId = await canonicalFilesWindowId(page);
        await page.locator(`[data-workspace-window-titlebar="${filesId}"]`).click({
          position: { x: 20, y: 3 },
        });
        await page.setViewportSize({ width: 800, height: 900 });
        await page.waitForFunction(
          () => document.querySelectorAll('[data-workspace-window-id]').length === 1,
        );
        const survivor = page.locator('[data-workspace-window-current="true"]');
        expect(await survivor.getAttribute('data-workspace-window-id')).toBe(filesId);
        expect(await survivor.getAttribute('data-workspace-window-active-surface')).toBe(
          'singleton:files',
        );
        await page
          .locator(`[role="tab"][aria-controls="${filesId}-panel-chat-view:${filesId}"]`)
          .click();
        await page.waitForFunction(
          () =>
            document.querySelector<HTMLTextAreaElement>(
              'textarea[placeholder="Reply..."]',
            )?.value === 'Draft survives Chat transfer',
        );
        fixture.assertNoBrowserErrors();
      },
    );
  });

  test('clamps parent resizing before nested windows cross the minimum size', async () => {
    await withChromiumFixture(
      'workspace-window-nested-resize-bounds',
      async (fixture, markPhase) => {
        await fixture.page.setViewportSize({ width: 2240, height: 900 });
        await createGitFixture(fixture.integration.dirs.project);
        const chatId = await createChat(fixture, 'workspace-window-nested-resize-bounds');
        await openChat(fixture, chatId);

        markPhase('creating three nested horizontal windows');
        const filesWindowId = await canonicalFilesWindowId(fixture.page);
        await fixture.page
          .locator(`[data-workspace-window-titlebar="${filesWindowId}"]`)
          .click({ position: { x: 3, y: 3 } });
        await waitForCurrentWorkspaceWindow(fixture.page, filesWindowId);
        await openNewWindow(fixture.page, 'Open Workbench');
        await fixture.page.waitForFunction(
          () => document.querySelectorAll('[data-workspace-window-id]').length === 3,
        );
        const host = fixture.page.locator('.workspace-host-region');
        expect(await host.evaluate((element) => element.getBoundingClientRect().width)).toBe(1920);
        const verticalResizers = fixture.page.locator(
          '[role="separator"][aria-label="Resize windows"][aria-orientation="vertical"]',
        );
        expect(await verticalResizers.count()).toBe(2);
        const resizerPositions = await verticalResizers.evaluateAll((resizers) =>
          resizers.map((resizer, index) => ({ index, left: resizer.getBoundingClientRect().left })),
        );
        const rootResizerIndex = resizerPositions.sort((left, right) => left.left - right.left)[0]
          ?.index;
        if (rootResizerIndex === undefined) throw new Error('Missing root workspace resizer.');
        const rootResizer = verticalResizers.nth(rootResizerIndex);
        await fixture.page.waitForFunction(() => {
          const raw = localStorage.getItem('workspace_layout_v2');
          if (!raw) return false;
          let windowCount = 0;
          const visit = (node: unknown): void => {
            if (!node || typeof node !== 'object') return;
            const candidate = node as { type?: unknown; children?: unknown[] };
            if (candidate.type === 'window') {
              windowCount += 1;
              return;
            }
            candidate.children?.forEach(visit);
          };
          visit((JSON.parse(raw) as { root?: unknown }).root);
          return windowCount === 3;
        });
        const initialPersisted = await fixture.page.evaluate(() =>
          localStorage.getItem('workspace_layout_v2'),
        );
        if (!initialPersisted) throw new Error('Workspace layout was not persisted.');

        markPhase('dragging the parent partition to its nested minimum');
        const rootBounds = await rootResizer.boundingBox();
        if (!rootBounds) throw new Error('Root workspace resizer has no bounds.');
        const rootMaximum = await rootResizer.getAttribute('aria-valuemax');
        if (!rootMaximum) throw new Error('Root workspace resizer has no maximum.');
        await fixture.page.mouse.move(
          rootBounds.x + rootBounds.width / 2,
          rootBounds.y + rootBounds.height / 2,
        );
        await fixture.page.mouse.down();
        await fixture.page.mouse.move(rootBounds.x + 1000, rootBounds.y + rootBounds.height / 2, {
          steps: 20,
        });
        await fixture.page.mouse.up();
        await fixture.page.waitForFunction(
          ({ expectedIndex, expectedMaximum }) =>
            document
              .querySelectorAll(
                '[role="separator"][aria-label="Resize windows"][aria-orientation="vertical"]',
              )
              [expectedIndex]?.getAttribute('aria-valuenow') === expectedMaximum,
          { expectedIndex: rootResizerIndex, expectedMaximum: rootMaximum },
        );
        const clampedWidths = await fixture.page
          .locator(WINDOW_SELECTOR)
          .evaluateAll((windows) =>
            windows.map((workspaceWindow) => workspaceWindow.getBoundingClientRect().width),
          );
        expect(Math.floor(Math.min(...clampedWidths))).toBeGreaterThanOrEqual(240);
        expect(await workspaceWindowIds(fixture.page)).toHaveLength(3);
        await fixture.page.waitForFunction(
          (previous) => localStorage.getItem('workspace_layout_v2') !== previous,
          initialPersisted,
        );
        const resizedPersisted = await fixture.page.evaluate(() =>
          localStorage.getItem('workspace_layout_v2'),
        );

        markPhase('restoring the bounded nested ratio');
        await fixture.page.reload({ waitUntil: 'domcontentloaded' });
        await fixture.page.waitForFunction(
          () => document.querySelectorAll('[data-workspace-window-id]').length === 3,
        );
        const restoredWidths = await fixture.page
          .locator(WINDOW_SELECTOR)
          .evaluateAll((windows) =>
            windows.map((workspaceWindow) => workspaceWindow.getBoundingClientRect().width),
          );
        expect(Math.floor(Math.min(...restoredWidths))).toBeGreaterThanOrEqual(240);
        expect(await workspaceWindowIds(fixture.page)).toHaveLength(3);
        expect(await fixture.page.evaluate(() => localStorage.getItem('workspace_layout_v2'))).toBe(
          resizedPersisted,
        );
        fixture.assertNoBrowserErrors();
      },
    );
  });

  test('reveals and isolates inline close controls on multiplexed tabs', async () => {
    await withChromiumFixture('workspace-tab-inline-close', async (fixture, markPhase) => {
      await createGitFixture(fixture.integration.dirs.project);
      const filePath = join(fixture.integration.dirs.project, 'inline-close.ts');
      await writeFile(filePath, 'export const closable = true;\n', 'utf8');
      const chatId = await createChat(fixture, 'workspace-tab-inline-close');
      await openChat(fixture, chatId);
      const windowId = await fixture.page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!windowId) throw new Error('Missing current workspace window.');

      markPhase('opening a file as a workspace tab');
      await openWindowTab(fixture.page, windowId, 'Open Files');
      await fixture.page.locator('[data-file-tree-grid]').waitFor({ state: 'visible' });
      await fixture.page
        .locator(`[data-file-tree-row] [role="rowheader"][title="${filePath}"]`)
        .locator('..')
        .click();
      const fileTab = fixture.page.getByRole('tab', { name: 'inline-close.ts', exact: true });
      await fileTab.waitFor({ state: 'visible' });
      const panelId = await fileTab.getAttribute('aria-controls');
      if (!panelId) throw new Error('File tab has no controlled panel.');
      const surfaceId = panelId.slice(`${windowId}-panel-`.length);
      const closeSelector = `[data-workspace-window-tab-close="${surfaceId}"]`;
      const closeButton = fixture.page.locator(closeSelector);
      const waitForCloseOpacity = (opacity: string) =>
        fixture.page.waitForFunction(
          ({ selector, expectedOpacity }) => {
            const close = document.querySelector(selector);
            return close !== null && getComputedStyle(close).opacity === expectedOpacity;
          },
          { selector: closeSelector, expectedOpacity: opacity },
        );
      await closeButton.waitFor({ state: 'attached' });

      markPhase('checking hover and keyboard visibility without tab movement');
      const widthBefore = (await fileTab.boundingBox())?.width;
      expect(widthBefore).toBeGreaterThan(0);
      await waitForCloseOpacity('0');
      await fileTab.hover();
      await waitForCloseOpacity('1');
      expect((await fileTab.boundingBox())?.width).toBe(widthBefore);

      markPhase('routing the hover close region through the tab context menu');
      await closeButton.click({ button: 'right' });
      await fixture.page.getByRole('menuitem', { name: 'Close tab' }).waitFor({ state: 'visible' });
      expect(await fileTab.count()).toBe(1);
      await fixture.page.keyboard.press('Escape');

      await fixture.page.mouse.move(0, 0);
      await fileTab.focus();
      await waitForCloseOpacity('1');
      await fixture.page.keyboard.press('Tab');
      const firstAddControl = fixture.page
        .locator(`[data-workspace-window-add-controls="${windowId}"] button`)
        .first();
      expect(await firstAddControl.evaluate((element) => document.activeElement === element)).toBe(
        true,
      );
      await fixture.page.keyboard.press('Shift+Tab');
      expect(await fileTab.evaluate((element) => document.activeElement === element)).toBe(true);

      markPhase('preserving active Files focus after a same-window pointer close');
      await fixture.page.locator(`[id="${windowId}-tab-singleton:files"]`).click();
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') === 'singleton:files',
        windowId,
      );
      const activeFilesRow = fixture.page
        .locator(`[data-file-tree-row] [role="rowheader"][title="${filePath}"]`)
        .locator('..');
      await activeFilesRow.focus();
      await fileTab.hover();
      await closeButton.click();
      await closeButton.waitFor({ state: 'detached' });
      await fixture.page.waitForFunction(
        (expectedPath) =>
          document.activeElement
            ?.querySelector('[role="rowheader"]')
            ?.getAttribute('title') === expectedPath,
        filePath,
      );

      markPhase('reopening the file before creating a second window');
      await activeFilesRow.click();
      await fileTab.waitFor({ state: 'visible' });
      const keyboardPanelId = await fileTab.getAttribute('aria-controls');
      if (!keyboardPanelId) throw new Error('Reopened file tab has no controlled panel.');
      const keyboardSurfaceId = keyboardPanelId.slice(`${windowId}-panel-`.length);
      const keyboardCloseButton = fixture.page.locator(
        `[data-workspace-window-tab-close="${keyboardSurfaceId}"]`,
      );
      await keyboardCloseButton.waitFor({ state: 'attached' });
      await fixture.page.locator(`[id="${windowId}-tab-singleton:files"]`).click();

      markPhase('creating a second window while keeping the reopened file inactive');
      const currentWindowId = await openNewWindow(fixture.page, 'Open History');
      const currentTab = fixture.page.locator(
        `[data-workspace-window-id="${currentWindowId}"] [role="tab"][aria-selected="true"]`,
      );
      await currentTab.focus();

      markPhase('closing the inactive-window file from its hover region without stealing ownership');
      await keyboardCloseButton.hover();
      expect(
        await fixture.page
          .locator('[data-workspace-window-current="true"]')
          .getAttribute('data-workspace-window-id'),
      ).toBe(currentWindowId);
      await keyboardCloseButton.click();
      await keyboardCloseButton.waitFor({ state: 'detached' });
      expect(
        await fixture.page
          .locator(`[data-workspace-window-id="${windowId}"]`)
          .getAttribute('data-workspace-window-active-surface'),
      ).toBe('singleton:files');
      expect(
        await fixture.page
          .locator('[data-workspace-window-current="true"]')
          .getAttribute('data-workspace-window-id'),
      ).toBe(currentWindowId);
      await fixture.page.waitForFunction(
        (expectedWindowId) => {
          const active = document.activeElement;
          return (
            active?.getAttribute('role') === 'tab' &&
            active.closest('[data-workspace-window-id]')?.getAttribute('data-workspace-window-id') ===
              expectedWindowId
          );
        },
        currentWindowId,
      );
      fixture.assertNoBrowserErrors();
    });
  });

  test('reveals an inactive tab close control and hover background on a trackpad with touch primary input', async () => {
    const browser = await chromium.launch({
      headless: true,
      args: [IPAD_TRACKPAD_BLINK_SETTINGS],
    });
    try {
      await withChromiumFixture(
        'workspace-tab-trackpad-hover',
        async (fixture, markPhase) => {
          const { page } = fixture;
          const chatId = await createChat(fixture, 'workspace-tab-trackpad-hover');
          await openChat(fixture, chatId);
          const windowId = await page
            .locator('[data-workspace-window-current="true"]')
            .getAttribute('data-workspace-window-id');
          if (!windowId) throw new Error('Missing current workspace window.');

          markPhase('opening a second tab so the chat tab becomes inactive');
          await openWindowTab(page, windowId, 'Open Chat Map');
          const chatMapTab = page.locator(`[id="${windowId}-tab-singleton:chat-map"]`);
          const chatTab = page.locator(`[id="${windowId}-tab-chat-view:${windowId}"]`);
          await browserExpect(chatMapTab).toHaveAttribute('aria-selected', 'true');
          await browserExpect(chatTab).toHaveAttribute('aria-selected', 'false');

          markPhase('verifying trackpad any-hover and any-pointer media capabilities');
          expect(
            await page.evaluate(() => ({
              hoverHover: matchMedia('(hover: hover)').matches,
              anyHover: matchMedia('(any-hover: hover)').matches,
              pointerFine: matchMedia('(pointer: fine)').matches,
              anyPointerFine: matchMedia('(any-pointer: fine)').matches,
            })),
          ).toEqual({
            hoverHover: false,
            anyHover: true,
            pointerFine: false,
            anyPointerFine: true,
          });

          markPhase('checking unhovered baseline without tab focus');
          const closeSelector = `[data-workspace-window-tab-close="chat-view:${windowId}"]`;
          const closeButton = page.locator(closeSelector);
          await closeButton.waitFor({ state: 'attached' });
          await page.evaluate(() => {
            (document.activeElement as HTMLElement | null)?.blur();
          });
          await page.mouse.move(10, 400);
          const readClose = () =>
            page.evaluate((selector) => {
              const close = document.querySelector(selector);
              if (!close) return null;
              const styles = getComputedStyle(close);
              return { opacity: styles.opacity, pointerEvents: styles.pointerEvents };
            }, closeSelector);
          const readTabColors = () =>
            chatTab.evaluate((element) => {
              const styles = getComputedStyle(element);
              return { backgroundColor: styles.backgroundColor, color: styles.color };
            });
          await page.waitForFunction((selector) => {
            const close = document.querySelector(selector);
            if (!close) return false;
            const styles = getComputedStyle(close);
            return styles.opacity === '0' && styles.pointerEvents === 'none';
          }, closeSelector);
          expect(await readClose()).toEqual({ opacity: '0', pointerEvents: 'none' });
          expect(await chatTab.evaluate((element) => getComputedStyle(element).userSelect)).toBe(
            'none',
          );
          const baselineColors = await readTabColors();

          markPhase('hovering the inactive tab with any-hover hover and any-pointer fine');
          await chatTab.hover();
          await page.waitForFunction((selector) => {
            const close = document.querySelector(selector);
            if (!close) return false;
            const styles = getComputedStyle(close);
            return styles.opacity === '1' && styles.pointerEvents === 'auto';
          }, closeSelector);
          expect(await readClose()).toEqual({ opacity: '1', pointerEvents: 'auto' });
          await page.waitForFunction(
            ({ id, baselineBackground, baselineColor }) => {
              const tab = document.getElementById(id);
              if (!tab) return false;
              const styles = getComputedStyle(tab);
              return (
                styles.backgroundColor !== baselineBackground &&
                styles.backgroundColor !== 'rgba(0, 0, 0, 0)' &&
                styles.color !== baselineColor
              );
            },
            {
              id: `${windowId}-tab-chat-view:${windowId}`,
              baselineBackground: baselineColors.backgroundColor,
              baselineColor: baselineColors.color,
            },
          );
          fixture.assertNoBrowserErrors();
        },
        undefined,
        {},
        browser,
      );
    } finally {
      await closeChromiumBrowser(browser);
    }
  });

  test('keeps terminal close controls accessible across touch and narrow tab rails', async () => {
    await withChromiumFixture('workspace-terminal-inline-close', async (fixture, markPhase) => {
      const chatId = await createChat(fixture, 'workspace-terminal-inline-close');
      await openChat(fixture, chatId);
      const windowId = await fixture.page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!windowId) throw new Error('Missing current workspace window.');

      markPhase('opening a running terminal as a labeled tab');
      await openWindowTab(fixture.page, windowId, 'New Terminal');
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface')
            ?.startsWith('terminal:') === true,
        windowId,
      );
      const terminalSurfaceId = await fixture.page
        .locator(`[data-workspace-window-id="${windowId}"]`)
        .getAttribute('data-workspace-window-active-surface');
      if (!terminalSurfaceId?.startsWith('terminal:')) {
        throw new Error('Terminal surface is missing.');
      }
      const terminalTab = fixture.page.locator(`[id="${windowId}-tab-${terminalSurfaceId}"]`);
      const terminalLabel = await terminalTab.getAttribute('aria-label');
      if (!terminalLabel) throw new Error('Terminal tab label is missing.');
      const closeSelector = `[data-workspace-window-tab-close="${terminalSurfaceId}"]`;
      const closeButton = fixture.page.locator(closeSelector);
      const waitForCloseOpacity = (opacity: string) =>
        fixture.page.waitForFunction(
          ({ selector, expectedOpacity }) => {
            const close = document.querySelector(selector);
            return close !== null && getComputedStyle(close).opacity === expectedOpacity;
          },
          { selector: closeSelector, expectedOpacity: opacity },
        );
      await closeButton.waitFor({ state: 'attached' });
      await fixture.page.mouse.move(0, 0);
      await waitForCloseOpacity('0');

      markPhase('keeping the close control hidden and menu close available on touch devices');
      const cdp = await fixture.context.newCDPSession(fixture.page);
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
      expect(
        await fixture.page.evaluate(
          () => matchMedia('(hover: none) and (pointer: coarse)').matches,
        ),
      ).toBe(true);
      await waitForCloseOpacity('0');
      const terminalBounds = await terminalTab.boundingBox();
      if (!terminalBounds) throw new Error('Terminal tab has no touch target bounds.');
      const touchPoint = {
        x: terminalBounds.x + terminalBounds.width / 2,
        y: terminalBounds.y + terminalBounds.height / 2,
      };
      await cdp.send('Input.dispatchTouchEvent', {
        type: 'touchStart',
        touchPoints: [touchPoint],
      });
      await fixture.page.waitForTimeout(800);
      await fixture.page
        .getByRole('menuitem', { name: 'Close tab', exact: true })
        .waitFor({ state: 'visible' });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
      await fixture.page.keyboard.press('Escape');
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: false });

      markPhase('using the context menu when the tab rail becomes icon-only');
      const tabViewport = fixture.page.locator(`[data-workspace-window-tabs="${windowId}"]`);
      await tabViewport.evaluate((element) => {
        element.style.flex = '0 0 60px';
        element.style.width = '60px';
      });
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-tabs="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-tab-label-mode') === 'icon-only',
        windowId,
      );
      await closeButton.waitFor({ state: 'detached' });
      await terminalTab.click({ button: 'right' });
      await fixture.page
        .getByRole('menuitem', { name: 'Close tab', exact: true })
        .waitFor({ state: 'visible' });
      await fixture.page.keyboard.press('Escape');
      await tabViewport.evaluate((element) => {
        element.style.removeProperty('flex');
        element.style.removeProperty('width');
      });
      await closeButton.waitFor({ state: 'attached' });

      markPhase('detaching the running terminal through its inline close control');
      await terminalTab.hover();
      await closeButton.click();
      await closeButton.waitFor({ state: 'detached' });
      await fixture.page
        .locator(`[data-workspace-window-add-terminal-trigger="${windowId}"]`)
        .click();
      await fixture.page
        .getByRole('menuitem', { name: terminalLabel, exact: true })
        .waitFor({ state: 'visible' });
      fixture.assertNoBrowserErrors();
    }, undefined, { serverEnvironment: { GARCON_TERMINAL_SHELL: '/usr/bin/cat' } });
  });

  test('truncates long move destinations in both window menus', async () => {
    await withChromiumFixture('workspace-window-long-move-label', async (fixture, markPhase) => {
      const content = 'workspace-window-chat-with-a-deliberately-long-move-destination-title';
      const chatId = await createChat(fixture, content);
      await openChat(fixture, chatId);
      const sourceWindowId = await fixture.page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!sourceWindowId) throw new Error('Missing source workspace window.');

      markPhase('creating a long Chat destination');
      const chatSurfaceId = `chat-view:${sourceWindowId}`;
      await openWindowTab(fixture.page, sourceWindowId, 'New Terminal');
      await fixture.page.waitForFunction(
        ({ expectedWindowId, previousSurfaceId }) => {
          const activeSurfaceId = document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface');
          return Boolean(activeSurfaceId && activeSurfaceId !== previousSurfaceId);
        },
        {
          expectedWindowId: sourceWindowId,
          previousSurfaceId: chatSurfaceId,
        },
      );
      const terminalSurfaceId = await fixture.page
        .locator(`[data-workspace-window-id="${sourceWindowId}"]`)
        .getAttribute('data-workspace-window-active-surface');
      if (!terminalSurfaceId) throw new Error('Terminal surface is missing.');
      const destinationWindowId = await openChatTabBelow(
        fixture.page,
        sourceWindowId,
        `echo:${content}`,
        terminalSurfaceId,
      );
      const destinationTab = fixture.page.locator(
        `[data-workspace-window-tabs="${destinationWindowId}"] [role="tab"]`,
      );
      const destinationLabel = await destinationTab.getAttribute('aria-label');
      if (!destinationLabel) throw new Error('Long Chat destination label is missing.');
      expect(await destinationTab.getAttribute('title')).toBe(
        `${destinationLabel}\n${fixture.integration.dirs.project}\n${chatId}`,
      );
      const moveDestinationLabel = `Move to ${destinationLabel}`;

      const expectTruncatedDestination = async (): Promise<void> => {
        const item = fixture.page.getByRole('menuitem', {
          name: moveDestinationLabel,
          exact: true,
        });
        const metrics = await item.evaluate((menuItem) => {
          const label = menuItem.querySelector<HTMLElement>('span');
          if (!label) throw new Error('Move destination label is missing.');
          const styles = getComputedStyle(label);
          return {
            fullTitle: menuItem.getAttribute('title'),
            overflowX: styles.overflowX,
            textOverflow: styles.textOverflow,
            whiteSpace: styles.whiteSpace,
            isTruncated: label.scrollWidth > label.clientWidth,
          };
        });
        expect(metrics).toEqual({
          fullTitle: moveDestinationLabel,
          overflowX: 'hidden',
          textOverflow: 'ellipsis',
          whiteSpace: 'nowrap',
          isTruncated: true,
        });
      };

      markPhase('checking the active-tab actions menu');
      await fixture.page
        .locator(`[data-workspace-window-menu-trigger="${sourceWindowId}"]`)
        .click();
      await expectTruncatedDestination();
      await fixture.page.keyboard.press('Escape');
      await fixture.page
        .getByRole('menuitem', { name: moveDestinationLabel, exact: true })
        .waitFor({ state: 'detached' });

      markPhase('checking the tab context menu');
      await fixture.page.locator(`[id="${sourceWindowId}-tab-${terminalSurfaceId}"]`).click({
        button: 'right',
      });
      await expectTruncatedDestination();
      fixture.assertNoBrowserErrors();
    });
  });

  test('keeps Chat presentation and composer stable while Files acts on the first click', async () => {
    await withChromiumFixture('workspace-window-chat-presentation', async (fixture, markPhase) => {
      const content = 'workspace-window-shared-chat-presentation';
      const filePath = join(fixture.integration.dirs.project, 'focus-handoff.txt');
      await writeFile(filePath, 'focus handoff\n', 'utf8');
      const chatId = await createChat(fixture, content);
      await openChat(fixture, chatId);
      const chatWindowId = await fixture.page
        .locator('[data-workspace-window-current="true"]')
        .getAttribute('data-workspace-window-id');
      if (!chatWindowId) throw new Error('Missing Chat workspace window.');

      markPhase('opening a Files window and selecting a file row');
      const portableWindowId = await canonicalFilesWindowId(fixture.page);
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface') === 'singleton:files',
        portableWindowId,
      );

      const fileRow = fixture.page
        .locator(`[data-file-tree-row] [role="rowheader"][title="${filePath}"]`)
        .locator('..');
      const fileRowBounds = await fileRow.boundingBox();
      if (!fileRowBounds) throw new Error('File row is not visible.');

      markPhase('verifying the first Files click activates the window and opens the file');
      await fixture.page.locator(`[id="${chatWindowId}-tab-chat-view:${chatWindowId}"]`).click();
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector('[data-workspace-window-current="true"]')
            ?.getAttribute('data-workspace-window-id') === expectedWindowId,
        chatWindowId,
      );
      await fixture.page.mouse.move(
        fileRowBounds.x + fileRowBounds.width / 2,
        fileRowBounds.y + fileRowBounds.height / 2,
      );
      expect(await fileRow.evaluate((element) => element.matches(':hover'))).toBe(true);
      await fixture.page.mouse.click(
        fileRowBounds.x + fileRowBounds.width / 2,
        fileRowBounds.y + fileRowBounds.height / 2,
      );
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector('[data-workspace-window-current="true"]')
            ?.getAttribute('data-workspace-window-id') === expectedWindowId,
        portableWindowId,
      );
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
            ?.getAttribute('data-workspace-window-active-surface')
            ?.startsWith('file:'),
        portableWindowId,
      );
      const composer = fixture.page.locator(
        `[data-conversation-composer-host="chat-view:${chatWindowId}"] textarea[placeholder="Reply..."]`,
      );
      await composer.waitFor({ state: 'visible' });

      markPhase('measuring the visible non-current Chat panel');
      const panel = fixture.page.locator(
        `[data-workspace-window-id="${chatWindowId}"] [data-conversation-panel="chat-view:${chatWindowId}"]`,
      );
      await panel.getByText(`echo:${content}`, { exact: true }).waitFor();
      const backgroundPresentation = await chatTranscriptPresentation(panel);
      expect(await panel.locator('[style*="zoom"]').count()).toBe(0);

      markPhase('activating the same Chat panel without stealing focus to the composer');
      const messageBounds = await panel
        .getByText(`echo:${content}`, { exact: true })
        .boundingBox();
      if (!messageBounds) throw new Error('Visible Chat message is not available.');
      await fixture.page.mouse.click(
        messageBounds.x + messageBounds.width / 2,
        messageBounds.y + messageBounds.height / 2,
      );
      await fixture.page.waitForFunction(
        (expectedWindowId) =>
          document
            .querySelector('[data-workspace-window-current="true"]')
            ?.getAttribute('data-workspace-window-id') === expectedWindowId,
        chatWindowId,
      );
      await fixture.page.evaluate(
        () =>
          new Promise<void>((resolve) =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
          ),
      );
      expect(await composer.evaluate((element) => document.activeElement === element)).toBe(false);
      const foregroundPresentation = await chatTranscriptPresentation(panel);
      expect(await panel.locator('[style*="zoom"]').count()).toBe(0);

      expect(foregroundPresentation).toEqual(backgroundPresentation);
      fixture.assertNoBrowserErrors();
    });
  });

  test('keeps a bottom-pinned Chat at the end across window activation', async () => {
    await withChromiumFixture(
      'workspace-window-chat-bottom-activation',
      async (fixture, markPhase) => {
        const filePath = join(fixture.integration.dirs.project, 'bottom-anchor-handoff.txt');
        await writeFile(filePath, 'bottom anchor handoff\n', 'utf8');
        const turnContent = (index: number) =>
          `window-activation-turn-${index} ${Array.from(
            { length: 60 },
            (_, wordIndex) => `wrapping-word-${wordIndex + 1}`,
          ).join(' ')}`;
        const chatId = await createChat(fixture, turnContent(0));
        for (let index = 1; index < 24; index += 1) {
          const accepted = await fixture.integration.client.runDirectChat({
            chatId,
            content: turnContent(index),
            agent: fixture.integration.directAgents.openAi,
          });
          await fixture.integration.client.waitForTurnTerminal(chatId, accepted.turnId);
        }
        await openChat(fixture, chatId);
        await collapseCanonicalFilesWindow(fixture.page);
        const chatWindowId = await fixture.page
          .locator('[data-workspace-window-current="true"]')
          .getAttribute('data-workspace-window-id');
        if (!chatWindowId) throw new Error('Missing Chat workspace window.');

        const panelSelector = `[data-conversation-panel="chat-view:${chatWindowId}"]`;
        const viewport = fixture.page.locator(`${panelSelector} [data-chat-scroll-viewport]`);
        await viewport.waitFor({ state: 'visible' });

        markPhase('pinning the long transcript to the bottom');
        await viewport.evaluate(async (element) => {
          const scrollViewport = element as HTMLElement;
          scrollViewport.scrollTop = 0;
          scrollViewport.dispatchEvent(new Event('scroll'));
          while (
            scrollViewport.scrollTop + scrollViewport.clientHeight <
            scrollViewport.scrollHeight
          ) {
            scrollViewport.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 400 }));
            scrollViewport.scrollTop += Math.max(200, scrollViewport.clientHeight * 0.75);
            await new Promise<void>((resolve) =>
              requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
            );
          }
        });
        await fixture.page.waitForFunction((surfaceId) => {
          const scrollViewport = document.querySelector<HTMLElement>(
            `[data-conversation-panel="${surfaceId}"] [data-chat-scroll-viewport]`,
          );
          return (
            scrollViewport !== null &&
            scrollViewport.scrollHeight > scrollViewport.clientHeight &&
            scrollViewport.scrollHeight - scrollViewport.clientHeight - scrollViewport.scrollTop <=
              1
          );
        }, `chat-view:${chatWindowId}`);
        const tailText = `echo:${turnContent(23)}`;
        const beforeTailBounds = await viewport.getByText(tailText, { exact: true }).boundingBox();
        if (!beforeTailBounds)
          throw new Error('Missing the bottom transcript row before the split.');
        const beforeSplit = await viewport.evaluate((element) => {
          const scrollViewport = element as HTMLElement;
          return { clientWidth: scrollViewport.clientWidth };
        });

        markPhase('opening and activating a Files window');
        const filesWindowId = await openNewWindow(fixture.page, 'Open Files');
        await fixture.page
          .locator(`[data-file-tree-row] [role="rowheader"][title="${filePath}"]`)
          .locator('..')
          .click();
        await fixture.page.waitForFunction(
          (expectedWindowId) =>
            document
              .querySelector(`[data-workspace-window-id="${expectedWindowId}"]`)
              ?.getAttribute('data-workspace-window-active-surface')
              ?.startsWith('file:'),
          filesWindowId,
        );
        const composer = fixture.page.locator(
          `[data-conversation-composer-host="chat-view:${chatWindowId}"] textarea[placeholder="Reply..."]`,
        );
        await composer.waitFor({ state: 'visible' });
        await viewport.click({ position: { x: 10, y: 10 } });
        await fixture.page.waitForFunction(
          (expectedWindowId) =>
            document
              .querySelector('[data-workspace-window-current="true"]')
              ?.getAttribute('data-workspace-window-id') === expectedWindowId,
          chatWindowId,
        );
        await fixture.page.evaluate(
          () =>
            new Promise<void>((resolve) =>
              requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
            ),
        );
        expect(await composer.evaluate((element) => document.activeElement === element)).toBe(false);

        markPhase('verifying the restored live viewport remains bottom-pinned');
        await fixture.page.waitForFunction((surfaceId) => {
          const scrollViewport = document.querySelector<HTMLElement>(
            `[data-conversation-panel="${surfaceId}"] [data-chat-scroll-viewport]`,
          );
          return (
            scrollViewport !== null &&
            scrollViewport.scrollHeight - scrollViewport.clientHeight - scrollViewport.scrollTop <=
              1
          );
        }, `chat-view:${chatWindowId}`);
        const afterActivation = await viewport.evaluate((element) => {
          const scrollViewport = element as HTMLElement;
          return { clientWidth: scrollViewport.clientWidth };
        });
        const afterTailBounds = await viewport.getByText(tailText, { exact: true }).boundingBox();
        if (!afterTailBounds)
          throw new Error('Missing the bottom transcript row after activation.');
        expect(afterActivation.clientWidth).toBeLessThan(beforeSplit.clientWidth);
        expect(afterTailBounds.height).toBeGreaterThan(beforeTailBounds.height);
        fixture.assertNoBrowserErrors();
      },
    );
  });

  test.each([
    { firstRow: false, clip: 8, retain: false },
    { firstRow: false, clip: 300, retain: true },
    { firstRow: true, clip: 8, retain: false },
    { firstRow: true, clip: 8, retain: true },
  ])('restores a partially visible row when moving Chat to a pane below: %j', async ({ firstRow, clip, retain }) => {
    await withChromiumFixture(`workspace-reader-split-${firstRow}-${clip}-${retain}`, async (fixture, markPhase) => {
      const { page } = fixture;
      await fixture.context.addInitScript(seedLocalSettings, { combineToolUseMessages: retain });
      const words = clip === 8 ? 60 : 280;
      const chatId = await createScrollableChat(fixture, 'reader', words);
      const { source, sourceFeed, feed } = await prepareReaderSplit(fixture, chatId);
      await feed.getByText(`echo:${scrollableTurn('reader', 7, words)}`, { exact: true }).waitFor();

      markPhase('detaching the reader on a clipped row');
      await feed.evaluate((element, firstRow) => {
        element.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1 }));
        element.scrollTop = firstRow ? 0 : (element.scrollHeight - element.clientHeight) / 2;
      }, firstRow);
      const clipped = await page.waitForFunction(({ selector, clip, firstRow }) => {
        const element = document.querySelector<HTMLElement>(selector);
        if (element?.dataset.chatPinnedToBottom !== 'false') return null;
        const view = element.getBoundingClientRect();
        const row = [...element.querySelectorAll<HTMLElement>('[data-chat-row-id]')].find(item => {
          const rect = item.getBoundingClientRect();
          return (!firstRow || item.dataset.chatRowId?.endsWith(':1')) &&
            rect.bottom > view.top && rect.top < view.bottom && rect.height > clip + 1;
        });
        if (!row) return null;
        element.scrollTop += row.getBoundingClientRect().top - view.top + clip;
        return row.dataset.chatRowId!;
      }, { selector: sourceFeed, clip, firstRow });
      const rowId = (await clipped.jsonValue())!;
      await page.locator(`[data-workspace-window-menu-trigger="${source}"]`).click();
      const savedOffset = await feed.locator(`[data-chat-row-id="${rowId}"]`).evaluate(row =>
        row.getBoundingClientRect().top - row.closest('[data-chat-scroll-viewport]')!.getBoundingClientRect().top,
      );
      expect(Math.abs(savedOffset + clip)).toBeLessThanOrEqual(1);

      markPhase('checking the first readable position in the new pane');
      const { offset } = await firstReaderPositionAfterSplit(page, source, chatId, {
        attribute: 'data-chat-row-id', id: rowId,
      });
      expect(Math.abs(offset - savedOffset), `first: ${offset}px, saved: ${savedOffset}px`).toBeLessThanOrEqual(1);
      fixture.assertNoBrowserErrors();
    });
  });

  test('restores a clipped tool summary without expanding it when moving Chat to a pane below', async () => {
    await withChromiumFixture('workspace-reader-split-summary', async (fixture, markPhase) => {
      const { page, context, integration } = fixture;
      await context.addInitScript(seedLocalSettings, { combineToolUseMessages: true });
      const { chatId } = await seedCombinedAnchorHistory(integration, { trailingAnchors: 35 });
      const { source, feed } = await prepareReaderSplit(fixture, chatId);
      await feed.getByText('Synthetic later anchor 34', { exact: true }).waitFor();
      markPhase('detaching the reader on the collapsed tool summary');
      await feed.evaluate(element => {
        element.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1 }));
        element.scrollTop = 0;
      });
      await browserExpect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'false');
      const summary = feed.locator('[data-chat-tool-group]');
      await browserExpect(summary).toHaveAttribute('aria-expanded', 'false');
      const anchorId = await summary.evaluate(button => {
        const viewport = button.closest<HTMLElement>('[data-chat-scroll-viewport]')!;
        viewport.scrollTop += button.getBoundingClientRect().top - viewport.getBoundingClientRect().top + 8;
        return button.getAttribute('data-chat-anchor-id');
      });
      if (!anchorId) throw new Error('Missing tool summary anchor');
      await page.locator(`[data-workspace-window-menu-trigger="${source}"]`).click();
      const savedOffset = await summary.evaluate(button =>
        button.getBoundingClientRect().top - button.closest('[data-chat-scroll-viewport]')!.getBoundingClientRect().top,
      );
      expect(Math.abs(savedOffset + 8)).toBeLessThanOrEqual(1);

      markPhase('checking the same disclosure on its first readable layout');
      const first = await firstReaderPositionAfterSplit(page, source, chatId, {
        attribute: 'data-chat-anchor-id', id: anchorId,
      });
      expect(first.expanded).toBe('false');
      expect(Math.abs(first.offset - savedOffset)).toBeLessThanOrEqual(1);
      fixture.assertNoBrowserErrors();
    });
  });

  test('keeps two bottom-pinned Chats at the end while the composer changes windows', async () => {
    await withChromiumFixture(
      'workspace-window-two-chat-bottom-handoff',
      async (fixture, markPhase) => {
        markPhase('creating two scrollable Chat panels');
        const firstChatId = await createScrollableChat(fixture, 'first-window');
        const secondChatId = await createScrollableChat(fixture, 'second-window');
        await openChat(fixture, firstChatId);
        await fixture.page
          .locator(`[data-sidebar-virtual-row="${secondChatId}"]`)
          .waitFor({ state: 'visible' });
        const firstWindowId = await fixture.page
          .locator('[data-workspace-window-current="true"]')
          .getAttribute('data-workspace-window-id');
        if (!firstWindowId) throw new Error('Missing the first Chat window.');

        const secondWindowId = await canonicalFilesWindowId(fixture.page);
        await dragChatToWindow(fixture.page, {
          chatId: secondChatId,
          windowId: secondWindowId,
          target: 'center',
          expectedLabel: 'Add as tab',
        });
        await conversationPanel(fixture.page, secondWindowId)
          .getByText(`echo:${scrollableTurn('second-window', 7)}`, { exact: true })
          .waitFor();

        const surfaceIds = [`chat-view:${firstWindowId}`, `chat-view:${secondWindowId}`];
        markPhase('pinning both Chat panels to their physical ends');
        for (const surfaceId of surfaceIds) {
          await fixture.page
            .locator(`[data-conversation-panel="${surfaceId}"] [data-chat-scroll-viewport]`)
            .evaluate((element) => {
              const viewport = element as HTMLElement;
              viewport.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 1 }));
              viewport.scrollTop = viewport.scrollHeight;
              viewport.dispatchEvent(new Event('scroll', { bubbles: true }));
            });
        }
        await fixture.page.waitForFunction((expectedSurfaceIds) => {
          return expectedSurfaceIds.every((surfaceId) => {
            const viewport = document.querySelector<HTMLElement>(
              `[data-conversation-panel="${surfaceId}"] [data-chat-scroll-viewport]`,
            );
            return (
              viewport !== null &&
              viewport.scrollHeight > viewport.clientHeight &&
              viewport.dataset.chatPinnedToBottom === 'true' &&
              viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop <= 1
            );
          });
        }, surfaceIds);

        markPhase('alternating clicks at different transcript heights');
        const switches = [
          { windowId: firstWindowId, surfaceId: surfaceIds[0]!, yFraction: 0.2 },
          { windowId: secondWindowId, surfaceId: surfaceIds[1]!, yFraction: 0.8 },
          { windowId: firstWindowId, surfaceId: surfaceIds[0]!, yFraction: 0.5 },
          { windowId: secondWindowId, surfaceId: surfaceIds[1]!, yFraction: 0.25 },
          { windowId: firstWindowId, surfaceId: surfaceIds[0]!, yFraction: 0.75 },
          { windowId: secondWindowId, surfaceId: surfaceIds[1]!, yFraction: 0.45 },
        ];
        for (const target of switches) {
          const viewport = fixture.page.locator(
            `[data-conversation-panel="${target.surfaceId}"] [data-chat-scroll-viewport]`,
          );
          const bounds = await viewport.boundingBox();
          if (!bounds) throw new Error(`Missing viewport geometry for ${target.surfaceId}.`);
          await viewport.click({
            position: {
              x: bounds.width / 2,
              y: Math.max(8, Math.min(bounds.height - 8, bounds.height * target.yFraction)),
            },
          });
          await fixture.page.waitForFunction(
            ({ expectedWindowId, expectedSurfaceId }) => {
              const currentWindowId = document
                .querySelector('[data-workspace-window-current="true"]')
                ?.getAttribute('data-workspace-window-id');
              const panel = document.querySelector<HTMLElement>(
                `[data-conversation-panel="${expectedSurfaceId}"]`,
              );
              return (
                currentWindowId === expectedWindowId &&
                panel?.dataset.conversationPanelComposerAnchor === 'true'
              );
            },
            { expectedWindowId: target.windowId, expectedSurfaceId: target.surfaceId },
          );
          await fixture.page.evaluate(
            () =>
              new Promise<void>((resolve) => {
                let remaining = 4;
                const next = () => {
                  remaining -= 1;
                  if (remaining === 0) resolve();
                  else requestAnimationFrame(next);
                };
                requestAnimationFrame(next);
              }),
          );

          const distancesFromEnd = await fixture.page.evaluate((expectedSurfaceIds) => {
            return expectedSurfaceIds.map((surfaceId) => {
              const viewport = document.querySelector<HTMLElement>(
                `[data-conversation-panel="${surfaceId}"] [data-chat-scroll-viewport]`,
              );
              if (!viewport) throw new Error(`Missing Chat viewport for ${surfaceId}.`);
              return viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop;
            });
          }, surfaceIds);
          expect(Math.max(...distancesFromEnd)).toBeLessThanOrEqual(1);
        }

        fixture.assertNoBrowserErrors();
      },
    );
  });

  test('replaces an inactive Chat tab icon while the Chat is processing', async () => {
    await withChromiumFixture(
      'workspace-window-processing-indicator',
      async (fixture, markPhase) => {
        await fixture.context.addInitScript(seedLocalSettings, { reduceMotion: true });
        await createGitFixture(fixture.integration.dirs.project);
        const content = 'workspace-window-processing';
        const held = fixture.integration.fakeProviders.openAi.holdNext({
          lastUserText: content,
        });
        const chatId = fixture.integration.newChatId();

        markPhase('starting held Chat');
        const started = await fixture.integration.client.startDirectChat({
          chatId,
          content,
          projectPath: fixture.integration.dirs.project,
          agent: fixture.integration.directAgents.openAi,
        });
        await held.received;
        await openChat(fixture, chatId);
        const sidebarSpinner = fixture.page.locator(
          `[data-sidebar-virtual-row="${chatId}"] .chat-processing-spinner`,
        );
        const sidebarIcon = sidebarSpinner.locator('svg');
        await browserExpect(sidebarIcon).toHaveCSS('width', '12px');
        await browserExpect(sidebarIcon).toHaveCSS('height', '12px');
        await browserExpect(sidebarSpinner).toHaveCSS('animation-name', 'none');
        const chatWindowId = await fixture.page
          .locator('[data-workspace-window-current="true"]')
          .getAttribute('data-workspace-window-id');
        if (!chatWindowId) throw new Error('Missing processing Chat window.');
        const chatSurfaceId = `chat-view:${chatWindowId}`;

        markPhase('opening an inactive Chat tab');
        await openWindowTab(fixture.page, chatWindowId, 'Open Compare');
        await browserExpect(fixture.page.locator(`[data-workspace-window-id="${chatWindowId}"]`))
          .toHaveAttribute('data-workspace-window-active-surface', 'singleton:git-compare');
        const chatTab = fixture.page.locator(`[id="${chatWindowId}-tab-${chatSurfaceId}"]`);
        const processingIndicator = chatTab.locator('[data-slot="chat-activity-indicator"]');
        const spinner = processingIndicator.locator('.chat-processing-spinner');
        await browserExpect(spinner).toBeVisible();
        const spinnerWidth = await spinner.locator('svg').evaluate((icon) => getComputedStyle(icon).width);
        await browserExpect(spinner).toHaveCSS('animation-name', 'spin');
        await fixture.page.emulateMedia({ reducedMotion: 'reduce' });
        await browserExpect(spinner).toHaveCSS('animation-name', 'none');
        const measurementTab = fixture.page.locator(`[data-window-tab-measure-id="${chatSurfaceId}"]`);
        await browserExpect(measurementTab.locator('[data-slot="chat-activity-indicator"]'))
          .toHaveCount(0);

        markPhase('restoring the Chat icon');
        held.releaseEcho();
        await fixture.integration.client.waitForTurnTerminal(chatId, started.turnId);
        await browserExpect(processingIndicator).toHaveCount(0);
        await browserExpect(chatTab.locator('.lucide-message-square')).toHaveCSS('width', spinnerWidth);
        fixture.assertNoBrowserErrors();
      },
    );
  });

  test('keeps a dirty file mounted while reversible fullscreen hides its window', async () => {
    await withChromiumFixture(
      'workspace-window-fullscreen-file-guard',
      async (fixture, markPhase) => {
        const project = fixture.integration.dirs.project;
        const filePath = join(project, 'dirty-fullscreen.txt');
        await writeFile(filePath, 'original\n', 'utf8');

        markPhase('opening Chat and Files windows');
        const chatId = await createChat(fixture, 'workspace-window-file-guard');
        await openChat(fixture, chatId);
        const chatWindow = fixture.page.locator('[data-workspace-window-current="true"]');
        const chatWindowId = await chatWindow.getAttribute('data-workspace-window-id');
        if (!chatWindowId) throw new Error('Missing current Chat window.');
        const filesWindowId = await canonicalFilesWindowId(fixture.page);
        await openFile(fixture.page, filePath);
        await fixture.page.waitForFunction(() =>
          [...document.querySelectorAll<HTMLElement>('[data-workspace-window-id]')].some(
            (element) => element.dataset.workspaceWindowActiveSurface?.startsWith('file:'),
          ),
        );

        markPhase('editing the file');
        const editor = fixture.page.locator('.cm-content[contenteditable="true"]');
        await editor.click();
        await editor.pressSequentially('dirty edit');
        await fixture.page.locator('[aria-label="Unsaved"]').waitFor({ state: 'visible' });
        await fixture.page
          .locator(`[data-workspace-window-id="${filesWindowId}"]`)
          .evaluate(
            (element) => ((element as HTMLElement).dataset.fullscreenInstance = 'dirty-file'),
          );

        markPhase('entering reversible fullscreen');
        await fixture.page.locator(`[data-workspace-window-fullscreen="${chatWindowId}"]`).click();
        await fixture.page.waitForFunction(
          (expectedWindowId) =>
            document
              .querySelector(`[data-workspace-window-fullscreen="${expectedWindowId}"]`)
              ?.getAttribute('aria-label') === 'Exit fullscreen',
          chatWindowId,
        );
        expect(await fixture.page.locator(WINDOW_SELECTOR).count()).toBe(2);
        expect(await fixture.page.getByRole('dialog').count()).toBe(0);
        expect(await fixture.page.locator('[aria-label="Unsaved"]').count()).toBe(1);
        expect(
          await fixture.page
            .locator(`[data-workspace-window-id="${filesWindowId}"]`)
            .evaluate((element) => ({
              hidden: element.classList.contains('hidden'),
              inert: (element as HTMLElement).inert,
              marker: (element as HTMLElement).dataset.fullscreenInstance,
            })),
        ).toEqual({ hidden: true, inert: true, marker: 'dirty-file' });

        markPhase('restoring the dirty file window');
        await fixture.page.locator(`[data-workspace-window-fullscreen="${chatWindowId}"]`).click();
        await fixture.page.waitForFunction((expectedWindowId) => {
          const workspaceWindow = document.querySelector<HTMLElement>(
            `[data-workspace-window-id="${expectedWindowId}"]`,
          );
          return Boolean(workspaceWindow && !workspaceWindow.classList.contains('hidden'));
        }, filesWindowId);
        await fixture.page.locator('[aria-label="Unsaved"]').waitFor({ state: 'visible' });
        expect(await fixture.page.getByRole('dialog').count()).toBe(0);
        expect(
          await fixture.page
            .locator(`[data-workspace-window-id="${filesWindowId}"]`)
            .getAttribute('data-fullscreen-instance'),
        ).toBe('dirty-file');
        fixture.assertNoBrowserErrors();
      },
    );
  });
});
