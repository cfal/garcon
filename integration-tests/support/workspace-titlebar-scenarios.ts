import type { Page } from 'playwright';
import { expect } from 'playwright/test';
import type {
  ChatBoard,
  ChatBoardCatalog,
  ChatBoardMutationResponse,
  CreateChatBoardResponse,
} from '../../contract/chat-boards.js';
import type { ChatTagsMutationResponse } from '../../contract/chat-tag-mutations.js';
import { normalizeTags } from '../../contract/tags.js';
import { clickWorkspaceWindowAddAction } from './chromium-workspace.js';
import type { IntegrationFixture } from './integration-fixture.js';
import { chatComposer, openWorkspace, openWorkspaceWithFilesWindow } from './workflow-browser.js';

const HELD_STYLESHEET_PATH = '/__garcon-held-stylesheet.css';
const WINDOW_ERRORS_KEY = '__garconWindowErrors';
const SAME_FRAME_RESIZE_KEY = '__garconSameFrameResize';
const INLINE_ADD_ACTION_ROOM_PX = 150;
const FRAMES_WITH_HELD_STYLESHEET = 3;
const CHAT_BOARD_VIEWPORT = { width: 2400, height: 900 } as const;
const CHAT_BOARD_COLUMN_ID = '22222222-2222-4222-8222-222222222222';
const CHAT_BOARD_CARD_COUNT = 3;
const CHAT_BOARD_AGENT_TAGS = `[data-chat-board-lane-list="${CHAT_BOARD_COLUMN_ID}"] [data-slot="chat-agent-tags"]`;
const CHAT_BOARD_CARD_TAGS = [
  'ready',
  'customer-experience',
  'release-management',
  'frontend-platform',
  'production-support',
  'quality-assurance',
  'security-review',
  'urgent',
] as const;

export interface SameFrameResize {
  readonly target: string;
  readonly style: Readonly<Record<string, string>>;
}

interface SameFrameResizeRecord {
  applied: boolean;
  targetDepths: number[];
  tabViewportDepth: number;
}

function recordWindowErrors(key: string): void {
  const errors: string[] = [];
  Object.defineProperty(window, key, { value: errors });
  window.addEventListener('error', event => errors.push(String(event.message)), true);
}

async function animationFrames(page: Page, count: number): Promise<void> {
  await page.evaluate(total => new Promise<void>(resolve => {
    let remaining = total;
    const step = () => {
      remaining -= 1;
      if (remaining <= 0) resolve();
      else requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }), count);
}

async function resizeWhenTriggerIsInserted(
  page: Page,
  titlebarSelector: string,
  resize: SameFrameResize,
): Promise<void> {
  await page.waitForFunction(selector => document.querySelectorAll(selector).length > 0, resize.target);
  await page.evaluate(({ key, target, style, trigger, tabs }) => {
    const depth = (node: Node | null) => {
      let count = 0;
      for (let current = node; current; current = current.parentNode) count += 1;
      return count;
    };
    const record = { applied: false, targetDepths: [] as number[], tabViewportDepth: 0 };
    Object.defineProperty(window, key, { value: record });
    const observer = new MutationObserver(() => {
      if (!document.querySelector(trigger)) return;
      observer.disconnect();
      const targets = Array.from(document.querySelectorAll<HTMLElement>(target));
      for (const element of targets) {
        for (const [name, value] of Object.entries(style)) element.style.setProperty(name, value);
      }
      record.targetDepths = targets.map(depth);
      record.tabViewportDepth = depth(document.querySelector(tabs));
      record.applied = true;
    });
    observer.observe(document.body, { childList: true, subtree: true });
  }, {
    key: SAME_FRAME_RESIZE_KEY,
    target: resize.target,
    style: resize.style,
    trigger: `${titlebarSelector} [data-workspace-window-add-trigger]`,
    tabs: `${titlebarSelector} [data-workspace-window-tabs]`,
  });
}

async function expectSameFrameResizeApplied(page: Page): Promise<void> {
  const record = await page.evaluate(
    key => (window as unknown as Record<string, SameFrameResizeRecord>)[key],
    SAME_FRAME_RESIZE_KEY,
  );
  expect(record.applied).toBe(true);
  expect(record.targetDepths.length).toBeGreaterThan(0);
  expect(Math.min(...record.targetDepths)).toBeGreaterThanOrEqual(record.tabViewportDepth);
}

async function adaptTitlebarWhileStylesheetLoads(
  page: Page,
  openPage: () => Promise<unknown>,
  resize: SameFrameResize | null,
): Promise<readonly string[]> {
  await page.addInitScript(recordWindowErrors, WINDOW_ERRORS_KEY);
  let releaseStylesheet = () => {};
  const stylesheetReleased = new Promise<void>(resolve => {
    releaseStylesheet = resolve;
  });
  await page.route(`**${HELD_STYLESHEET_PATH}`, async route => {
    await stylesheetReleased;
    await route.fulfill({ contentType: 'text/css', body: '' });
  });
  try {
    await openPage();
    const windowId = await page.locator('[data-workspace-window-current="true"]').getAttribute('data-workspace-window-id');
    if (!windowId) throw new Error('The workspace has no current window.');
    const titlebarSelector = `[data-workspace-window-titlebar="${windowId}"]`;
    const titlebar = page.locator(titlebarSelector);
    const tabViewport = titlebar.locator('[data-workspace-window-tabs]');
    const overflowTrigger = titlebar.locator('[data-workspace-window-add-trigger]');
    await expect(tabViewport).toHaveAttribute('data-workspace-tab-label-mode', 'full');
    await expect(overflowTrigger).toHaveCount(0);
    if (resize) await resizeWhenTriggerIsInserted(page, titlebarSelector, resize);

    await page.evaluate(href => {
      const link = document.createElement('link');
      link.rel = 'stylesheet';
      link.href = href;
      document.head.append(link);
    }, HELD_STYLESHEET_PATH);
    await titlebar.evaluate((header, room) => {
      const element = header as HTMLElement;
      const viewport = element.querySelector<HTMLElement>('[data-workspace-window-tabs]');
      const addControls = element.querySelector<HTMLElement>('[data-workspace-window-add-controls]');
      const tabs = Array.from(element.querySelectorAll<HTMLElement>('[data-window-tab-measure-id]'));
      if (!viewport || !addControls || tabs.length === 0) throw new Error('The title bar is not measurable.');
      const gap = Number.parseFloat(getComputedStyle(viewport).columnGap);
      const naturalTabsWidth = tabs.reduce(
        (width, tab, index) => width + tab.getBoundingClientRect().width + (index > 0 ? gap : 0),
        0,
      );
      const fixedWidth = element.getBoundingClientRect().width
        - viewport.getBoundingClientRect().width
        - addControls.getBoundingClientRect().width;
      element.style.width = `${Math.ceil(fixedWidth + naturalTabsWidth + room)}px`;
    }, INLINE_ADD_ACTION_ROOM_PX);
    await page.waitForFunction(
      selector => document.querySelector(selector) !== null,
      `${titlebarSelector} [data-workspace-window-add-trigger]`,
      { polling: 'raf' },
    );
    if (resize) await expectSameFrameResizeApplied(page);
    await animationFrames(page, FRAMES_WITH_HELD_STYLESHEET);
    releaseStylesheet();

    await expect(overflowTrigger).toBeVisible();
    await expect(tabViewport).toHaveAttribute('data-workspace-tab-label-mode', 'full');
    expect(await tabViewport.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    return await page.evaluate(key => [...(window as unknown as Record<string, string[]>)[key] ?? []], WINDOW_ERRORS_KEY);
  } finally {
    releaseStylesheet();
    await page.unrouteAll({ behavior: 'ignoreErrors' });
  }
}

export async function adaptTitlebarControlsWhileStylesheetLoads(
  page: Page,
  integration: IntegrationFixture,
): Promise<readonly string[]> {
  return await adaptTitlebarWhileStylesheetLoads(page, () => openWorkspace(page, integration), null);
}

export async function resizeFilesWindowWhileTitlebarTriggerIsWithheld(
  page: Page,
  integration: IntegrationFixture,
  resize: SameFrameResize,
): Promise<readonly string[]> {
  return await adaptTitlebarWhileStylesheetLoads(page, () => openWorkspaceWithFilesWindow(page, integration), resize);
}

async function seedTaggedChatBoard(integration: IntegrationFixture): Promise<string> {
  const catalog = await integration.client.get<ChatBoardCatalog>('/api/v1/chat-boards');
  const created = await integration.client.post<CreateChatBoardResponse>('/api/v1/chat-boards', {
    expectedRevision: catalog.revision,
    name: 'Delivery',
  });
  const board: ChatBoard = {
    id: created.boardId,
    name: 'Delivery',
    columns: [{ id: CHAT_BOARD_COLUMN_ID, name: 'Ready', match: 'all', tags: normalizeTags([...CHAT_BOARD_CARD_TAGS]) }],
  };
  await integration.client.put<ChatBoardMutationResponse>('/api/v1/chat-boards', {
    expectedRevision: created.catalog.revision,
    board,
  });
  const chatIds: string[] = [];
  for (let index = 0; index < CHAT_BOARD_CARD_COUNT; index += 1) {
    const chatId = integration.newChatId();
    chatIds.push(chatId);
    const started = await integration.client.startDirectChat({
      chatId,
      content: `Synthetic board card ${index + 1}`,
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    await integration.client.patch<ChatTagsMutationResponse>('/api/v1/chats/tags/delta', {
      chatId,
      addTags: [...CHAT_BOARD_CARD_TAGS],
    });
  }
  const [firstChatId] = chatIds;
  if (!firstChatId) throw new Error('The chat board has no cards.');
  return firstChatId;
}

async function openChatBoard(page: Page, integration: IntegrationFixture, chatId: string): Promise<void> {
  await page.setViewportSize(CHAT_BOARD_VIEWPORT);
  await page.goto(`${integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`);
  await expect(chatComposer(page)).toBeVisible();
  await clickWorkspaceWindowAddAction(page, 'Open Chat Board');
  await expect(page.locator(`[data-chat-board-lane-list="${CHAT_BOARD_COLUMN_ID}"]`)).toBeVisible();
  await expect(page.locator(CHAT_BOARD_AGENT_TAGS)).toHaveCount(CHAT_BOARD_CARD_COUNT);
}

export async function resizeChatBoardWhileTitlebarTriggerIsWithheld(
  page: Page,
  integration: IntegrationFixture,
  resize: SameFrameResize,
): Promise<readonly string[]> {
  const chatId = await seedTaggedChatBoard(integration);
  return await adaptTitlebarWhileStylesheetLoads(page, () => openChatBoard(page, integration, chatId), resize);
}

export const CHAT_AGENT_TAGS_RESIZE: SameFrameResize = {
  target: CHAT_BOARD_AGENT_TAGS,
  style: { 'padding-right': '1px' },
};

export const FILE_BREADCRUMBS_RESIZE: SameFrameResize = {
  target: '[data-file-tree-breadcrumbs]',
  style: { 'padding-right': '1px' },
};

export const SURFACE_ACTIONS_RESIZE: SameFrameResize = {
  target: '[data-responsive-surface-actions]',
  style: { 'padding-right': '1px' },
};
