import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import type { Browser, BrowserContext, Page, Request, Response, Route } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import {
  parseReorderChatRequest,
  parseReorderChatResponse,
  parseSortChatOrderRequest,
  parseSortChatOrderResponse,
  type ReorderChatRequest,
  type ReorderChatResponse,
  type PersistedChatOrderGroup,
  type SortChatOrderRequest,
  type SortChatOrderResponse,
} from '../../../contract/chat-order-contracts.js';
import {
  compareChatOrderNewestFirst,
  type ChatOrderSortKey,
} from '../../../contract/chat-order-sort.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import {
  authenticateChromiumContext,
  closeChromiumBrowser,
  launchChromiumBrowser,
  withChromiumFixture,
  type ChromiumFixture as BaseChromiumFixture,
} from '../../support/chromium-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { createSidebarDelegationFixture } from '../../support/sidebar-delegation-fixture.js';

const CHAT_ROW_SELECTOR = '[data-sidebar-virtual-row][data-sidebar-virtual-list-row="normal"]';
const SIDEBAR_SCROLL_AREA = '[data-slot="scroll-area"]:has([data-sidebar-virtual-list])';
const SIDEBAR_VIEWPORT = `${SIDEBAR_SCROLL_AREA} [data-slot="scroll-area-viewport"]`;
const SIDEBAR_SCROLLBAR = `${SIDEBAR_SCROLL_AREA} [data-slot="scroll-area-scrollbar"]`;
const TITLE_SELECTOR = '[data-slot="chat-summary-header"]';
const SINGLE_LINE_ROW_HEIGHT = 40;
const DETAILED_ROW_HEIGHT = 76;
const COMPACT_ROW_HEIGHT = 62;
const SCROLL_BAND_INSET_PX = 24;
const DRAG_START_MOVEMENT_PX = 6;
const SINGLE_MOVE_PREVIEW_LIMIT_MS = 500;
const LIST_BOTTOM_PADDING_PX = 16;
const SIDEBAR_INSET_STEP_PX = 12;
const FLAT_SETTINGS = {
  sidebarSortMode: 'manual',
  sidebarNestDelegatedChats: false,
} as const;
const NESTED_SETTINGS = {
  sidebarSortMode: 'manual',
  sidebarNestDelegatedChats: true,
  sidebarHideIdleDelegatedChats: false,
  collapseDelegatedChatsByDefault: false,
} as const;

let sharedBrowser: Browser | undefined;
beforeAll(async () => {
  sharedBrowser = await launchChromiumBrowser();
});
afterAll(async () => {
  if (sharedBrowser) await closeChromiumBrowser(sharedBrowser);
});

type DropSlotState = 'origin' | 'target';
type ViewportEdge = 'top' | 'bottom';

interface SidebarPoint {
  x: number;
  y: number;
}

interface SidebarItem {
  id: string | null;
  kind: string;
  top: number;
  size: number;
  depth: number | null;
  shift: number;
  opacity: number;
  y: number;
  lifted: boolean;
  contentInset: number | null;
}

interface SidebarDropSlot {
  state: DropSlotState;
  top: number;
  height: number;
  inset: number;
  text: string;
}

interface SidebarOffscreenCue {
  edge: string;
  text: string;
  top: number;
  bottom: number;
}

interface SidebarGeometry {
  scrollTop: number;
  scrollHeight: number;
  sizerHeight: number;
  listHeight: number;
  sizerTop: number;
  viewport: { top: number; bottom: number; left: number; right: number };
  items: SidebarItem[];
  slots: SidebarDropSlot[];
  cues: SidebarOffscreenCue[];
  dragModes: { id: string | null; mode: string }[];
  backToTop: number;
  scrollbar: {
    mounted: boolean;
    vertical: boolean;
    pointerEvents: string | null;
  };
}

interface ScrollSample {
  at: number;
  top: number;
}

interface ScrollObservation {
  after: number;
  minimumSamples: number;
  past: number;
  direction: 'up' | 'down';
  timeout?: number;
}

interface DragProbe {
  inputAt: number | null;
  slotAt: number | null;
  inputEvents: number;
  expectedTop: number | null;
  markSlot: () => void;
}

interface SidebarDrag {
  sourceId: string;
  sourceSize: number;
  grabOffset: number;
  resting: SidebarGeometry;
}

interface DropTarget {
  targetId: string;
  position: 'before' | 'after';
}

interface LandingExpectation extends DropTarget {
  fraction?: number;
  slotTop?: number;
  cues?: string[];
  lifted?: boolean;
}

interface PreviewDrag {
  sourceId: string;
  resting?: SidebarGeometry;
}

interface PreviewExpectation {
  sourceId: string;
  state: DropSlotState;
  anchor?: LandingExpectation;
  slotTop?: number;
  cues?: string[];
  lifted?: boolean;
}

interface OrderExchange {
  request: {
    method: string;
    url: string;
    body: string | null;
  };
  response?: {
    status: number;
    body: string | null;
  };
}

interface ChromiumFixture extends BaseChromiumFixture {
  reorderExchanges: OrderExchange[];
  sortExchanges: OrderExchange[];
}

function isReorderRequest(request: Request): boolean {
  return request.method() === 'POST' && new URL(request.url()).pathname === '/api/v1/chats/reorder';
}

function isSortRequest(request: Request): boolean {
  return request.method() === 'POST' && new URL(request.url()).pathname === '/api/v1/chats/sort';
}

async function serverBandOrder(
  integration: IntegrationFixture,
  band: PersistedChatOrderGroup,
): Promise<string[]> {
  return (await integration.client.listChats()).sessions
    .filter((chat) => chat.orderGroup === band)
    .map((chat) => chat.id);
}

function normalOrder(integration: IntegrationFixture): Promise<string[]> {
  return serverBandOrder(integration, 'normal');
}

function sidebarOrder(page: Page, band: PersistedChatOrderGroup = 'normal'): Promise<string[]> {
  return page
    .locator(`[data-sidebar-virtual-row][data-sidebar-virtual-list-row="${band}"]`)
    .evaluateAll((rows) => rows.map((row) => (row as HTMLElement).dataset.sidebarVirtualRow ?? ''));
}

async function waitForSidebarOrder(
  page: Page,
  expected: readonly string[],
  band: PersistedChatOrderGroup = 'normal',
): Promise<void> {
  await browserExpect
    .poll(() => sidebarOrder(page, band), {
      timeout: 10_000,
      intervals: [50],
    })
    .toEqual([...expected]);
}

function capturedReorderRequests(fixture: ChromiumFixture): ReorderChatRequest[] {
  return fixture.reorderExchanges.map(({ request }) => {
    const parsed = parseReorderChatRequest(request.body ? JSON.parse(request.body) : null);
    if (!parsed) throw new Error(`Invalid captured reorder request: ${request.body ?? '<empty>'}`);
    return parsed;
  });
}

function capturedSortRequests(fixture: ChromiumFixture): SortChatOrderRequest[] {
  return fixture.sortExchanges.map(({ request }) => {
    const parsed = parseSortChatOrderRequest(request.body ? JSON.parse(request.body) : null);
    if (!parsed) throw new Error(`Invalid captured sort request: ${request.body ?? '<empty>'}`);
    return parsed;
  });
}

async function expectedNormalOrder(
  integration: IntegrationFixture,
  sortKey: ChatOrderSortKey,
): Promise<string[]> {
  const compare = compareChatOrderNewestFirst(sortKey);
  return (await integration.client.listChats()).sessions
    .filter((chat) => chat.orderGroup === 'normal')
    .map((chat) => ({
      id: chat.id,
      createdAt: chat.activity.createdAt,
      lastActivityAt: chat.activity.lastActivityAt,
    }))
    .sort(compare)
    .map((chat) => chat.id);
}

async function applySortPreset(
  page: Page,
  label: 'By creation time' | 'By activity',
): Promise<SortChatOrderResponse> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Reorder chats', exact: true }).click();
  const preset = page.getByRole('menuitem', { name: label, exact: true });
  await preset.waitFor();
  const responsePromise = page.waitForResponse((response) => isSortRequest(response.request()), {
    timeout: 10_000,
  });
  await preset.click();
  const parsed = parseSortChatOrderResponse(await (await responsePromise).json());
  if (!parsed) throw new Error('Invalid chat order sort response.');
  return parsed;
}

function readSidebar(page: Page): Promise<SidebarGeometry> {
  return page.evaluate(
    ({ scrollbarSelector, viewportSelector }) => {
      const viewport = document.querySelector<HTMLElement>(viewportSelector);
      const sizer = document.querySelector<HTMLElement>('[data-sidebar-virtual-sizer]');
      const list = document.querySelector<HTMLElement>('[data-sidebar-virtual-list]');
      if (!viewport || !sizer || !list) throw new Error('Missing sidebar list geometry.');
      const bounds = viewport.getBoundingClientRect();
      const sizerBox = sizer.getBoundingClientRect();
      const sizerTop = sizerBox.top;
      const pixels = (value: string, pattern: RegExp): number => {
        const normalized = value.trim();
        if (normalized === '' || normalized === 'none' || normalized === '0px') return 0;
        const match = pattern.exec(normalized);
        const parsed = Number(match?.[1]);
        if (!match || !Number.isFinite(parsed)) {
          throw new Error(`Unexpected sidebar CSS pixel value: ${JSON.stringify(value)}.`);
        }
        return parsed;
      };
      const scrollbar = document.querySelector<HTMLElement>(scrollbarSelector);
      return {
        scrollTop: viewport.scrollTop,
        scrollHeight: viewport.scrollHeight,
        sizerHeight: sizer.getBoundingClientRect().height,
        listHeight: list.getBoundingClientRect().height,
        sizerTop,
        viewport: {
          top: bounds.top,
          bottom: bounds.bottom,
          left: bounds.left,
          right: bounds.right,
        },
        items: [...sizer.querySelectorAll<HTMLElement>(':scope > [data-sidebar-virtual-item]')].map(
          (item) => {
            const row = item.querySelector<HTMLElement>('[data-sidebar-virtual-row]');
            const rect = item.getBoundingClientRect();
            const content = row?.querySelector<HTMLElement>('.chat-item-root > div > button');
            return {
              id: row?.dataset.sidebarVirtualRow ?? null,
              kind: item.dataset.sidebarVirtualItem ?? '',
              top: pixels(item.style.transform, /^translateY\(([-\d.e]+)px\)$/),
              size: rect.height,
              depth:
                row?.dataset.sidebarRowDepth === undefined
                  ? null
                  : Number(row.dataset.sidebarRowDepth),
              shift: pixels(getComputedStyle(item).translate, /^0px ([-\d.e]+)px$/),
              opacity: Number(getComputedStyle(item).opacity),
              y: rect.y,
              lifted: item.classList.contains('shadow-lg'),
              contentInset: content
                ? pixels(getComputedStyle(content).paddingLeft, /^([-\d.e]+)px$/)
                : null,
            };
          },
        ),
        slots: [...sizer.querySelectorAll<HTMLElement>('[data-sidebar-drop-slot]')].map((slot) => ({
          state: (slot.dataset.sidebarDropSlot ?? '') as DropSlotState,
          top: pixels(slot.style.top, /^([-\d.e]+)px$/),
          height: pixels(slot.style.height, /^([-\d.e]+)px$/),
          inset: slot.getBoundingClientRect().left - sizerBox.left,
          text: slot.textContent ?? '',
        })),
        cues: [...sizer.querySelectorAll<HTMLElement>('[data-sidebar-drop-offscreen-cue]')].map(
          (cue) => {
            const rect = cue.getBoundingClientRect();
            return {
              edge: cue.dataset.sidebarDropOffscreenCue ?? '',
              text: cue.textContent ?? '',
              top: rect.y,
              bottom: rect.bottom,
            };
          },
        ),
        dragModes: [...sizer.querySelectorAll<HTMLElement>('[data-sidebar-drag-mode]')].map(
          (row) => ({
            id: row.dataset.sidebarVirtualRow ?? null,
            mode: row.dataset.sidebarDragMode ?? '',
          }),
        ),
        backToTop: document.querySelectorAll('[data-sidebar-back-to-top]').length,
        scrollbar: {
          mounted: scrollbar !== null,
          vertical: scrollbar ? scrollbar.clientHeight > scrollbar.clientWidth : false,
          pointerEvents: scrollbar ? getComputedStyle(scrollbar).pointerEvents : null,
        },
      };
    },
    {
      scrollbarSelector: SIDEBAR_SCROLLBAR,
      viewportSelector: SIDEBAR_VIEWPORT,
    },
  );
}

async function recordSidebarScrolls(page: Page): Promise<void> {
  await page.evaluate((viewportSelector) => {
    const viewport = document.querySelector<HTMLElement>(viewportSelector);
    if (!viewport) throw new Error('Missing sidebar viewport.');
    const samples: ScrollSample[] = [];
    Object.assign(window, { __sidebarScrolls: samples });
    viewport.addEventListener(
      'scroll',
      () => {
        samples.push({ at: performance.now(), top: viewport.scrollTop });
      },
      { passive: true },
    );
  }, SIDEBAR_VIEWPORT);
}

function recordedScrolls(page: Page, after = 0): Promise<ScrollSample[]> {
  return page.evaluate((since) => {
    const scoped = window as unknown as { __sidebarScrolls?: ScrollSample[] };
    return (scoped.__sidebarScrolls ?? []).filter((sample) => sample.at >= since);
  }, after);
}

async function expectSteadyScroll(
  page: Page,
  observation: ScrollObservation,
): Promise<ScrollSample[]> {
  const { timeout = 5_000, ...expected } = observation;
  const handle = await page.waitForFunction(
    ({ after, minimumSamples, past, direction }) => {
      const scoped = window as unknown as { __sidebarScrolls?: ScrollSample[] };
      const samples = (scoped.__sidebarScrolls ?? []).filter((sample) => sample.at >= after);
      if (samples.length < minimumSamples) return false;
      const last = samples.at(-1)!.top;
      if (direction === 'down' && last <= past) return false;
      if (direction === 'up' && last > past) return false;
      return samples;
    },
    expected,
    { timeout },
  );
  return handle.jsonValue() as Promise<ScrollSample[]>;
}

function expectMonotonicScroll(
  samples: readonly ScrollSample[],
  initialTop: number,
  direction: 'up' | 'down',
): void {
  let previous = initialTop;
  for (const sample of samples) {
    if (direction === 'up') expect(sample.top).toBeLessThanOrEqual(previous);
    else expect(sample.top).toBeGreaterThanOrEqual(previous);
    previous = sample.top;
  }
}

async function observeAnimationFrames(page: Page, count: number): Promise<void> {
  await page.waitForFunction(
    (remaining) =>
      new Promise<boolean>((resolve) => {
        const next = () => {
          remaining -= 1;
          if (remaining <= 0) resolve(true);
          else requestAnimationFrame(next);
        };
        requestAnimationFrame(next);
      }),
    count,
    { timeout: 5_000 },
  );
}

async function withGatedFirstReorderSave<T>(
  page: Page,
  run: (releaseFirstSave: () => Promise<Response>) => Promise<T>,
  reject = false,
): Promise<T> {
  const routePattern = '**/api/v1/chats/reorder';
  const release = Promise.withResolvers<void>();
  let requestStarted = false;
  let responseRequired = false;
  const routeHandler = async (route: Route) => {
    requestStarted = true;
    await release.promise;
    if (reject) {
      await route.fulfill({
        status: 400,
        json: { error: 'Rejected', errorCode: 'VALIDATION_FAILED' },
      });
    } else {
      await route.continue();
    }
  };
  await page.route(routePattern, routeHandler, { times: 1 });
  type SettledResponse = { response: Response } | { error: Error };
  let settled: Promise<SettledResponse> | undefined;
  const armResponse = (): Promise<SettledResponse> => {
    settled ??= page
      .waitForResponse((response) => isReorderRequest(response.request()), {
        timeout: 10_000,
      })
      .then(
        (response) => ({ response }),
        (error: unknown) => ({
          error: error instanceof Error ? error : new Error(String(error)),
        }),
      );
    return settled;
  };
  const releaseFirstSave = async (): Promise<Response> => {
    responseRequired = true;
    const response = armResponse();
    release.resolve();
    const result = await response;
    if ('error' in result) throw result.error;
    return result.response;
  };
  try {
    return await run(releaseFirstSave);
  } finally {
    const response = requestStarted || responseRequired ? armResponse() : undefined;
    release.resolve();
    if (response) await response;
    await page.unroute(routePattern, routeHandler);
  }
}

function pageClock(page: Page): Promise<number> {
  return page.evaluate(() => performance.now());
}

async function trackSingleMoveLatency(
  page: Page,
): Promise<(move: () => Promise<void>, expectedTop: number) => Promise<void>> {
  await page.evaluate(() => {
    const sizer = document.querySelector<HTMLElement>('[data-sidebar-virtual-sizer]')!;
    const probe: DragProbe = {
      inputAt: null,
      slotAt: null,
      inputEvents: 0,
      expectedTop: null,
      markSlot: () => {},
    };
    probe.markSlot = () => {
      const slot = sizer.querySelector<HTMLElement>('[data-sidebar-drop-slot="target"]');
      if (
        probe.inputAt !== null &&
        probe.slotAt === null &&
        probe.expectedTop !== null &&
        slot &&
        Math.abs(Number.parseFloat(slot.style.top) - probe.expectedTop) <= 1
      ) {
        probe.slotAt = performance.now();
      }
    };
    Object.assign(window, { __dragProbe: probe });
    for (const type of ['dragstart', 'dragenter', 'dragover']) {
      sizer.addEventListener(
        type,
        () => {
          probe.inputEvents += 1;
          if (probe.inputAt === null) probe.inputAt = performance.now();
          probe.markSlot();
        },
        { capture: true },
      );
    }
    new MutationObserver(probe.markSlot).observe(sizer, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['data-sidebar-drop-slot', 'style'],
    });
  });
  return async (move, expectedTop) => {
    await page.evaluate((top) => {
      const probe = (window as unknown as { __dragProbe: DragProbe }).__dragProbe;
      Object.assign(probe, {
        inputAt: null,
        slotAt: null,
        inputEvents: 0,
        expectedTop: top,
      });
    }, expectedTop);
    await move();
    await browserExpect
      .poll(
        () =>
          page.evaluate(
            () => (window as unknown as { __dragProbe: DragProbe }).__dragProbe.slotAt !== null,
          ),
        { timeout: 5_000, intervals: [20, 40] },
      )
      .toBe(true);
    await page.evaluate(
      () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())),
    );
    const timing = await page.evaluate(() => {
      const { inputAt, slotAt, inputEvents } = (window as unknown as { __dragProbe: DragProbe })
        .__dragProbe;
      return { inputAt, slotAt, inputEvents };
    });
    expect(timing.inputEvents).toBeGreaterThanOrEqual(1);
    expect(timing.slotAt).not.toBeNull();
    expect(timing.slotAt! - timing.inputAt!).toBeLessThan(SINGLE_MOVE_PREVIEW_LIMIT_MS);
  };
}

async function expectSlotTopMismatchIgnored(page: Page): Promise<void> {
  const result = await page.evaluate(() => {
    const sizer = document.querySelector<HTMLElement>('[data-sidebar-virtual-sizer]')!;
    const slot = sizer.querySelector<HTMLElement>('[data-sidebar-drop-slot="target"]');
    if (!slot) throw new Error('Expected a target slot before checking slot top mismatch.');
    const currentTop = Number.parseFloat(slot.style.top);
    const probe = (window as unknown as { __dragProbe: DragProbe }).__dragProbe;
    probe.inputAt = performance.now();
    probe.expectedTop = currentTop + 5;
    probe.slotAt = null;
    probe.markSlot();
    const mismatchMarked = probe.slotAt !== null;
    probe.expectedTop = currentTop;
    probe.markSlot();
    const matchingMarked = probe.slotAt !== null;
    probe.inputAt = null;
    probe.slotAt = null;
    probe.expectedTop = null;
    return { mismatchMarked, matchingMarked };
  });
  expect(result.mismatchMarked).toBe(false);
  expect(result.matchingMarked).toBe(true);
}

async function readDragTransitions(page: Page): Promise<{ animated: number; durations: string[] }> {
  return page.evaluate(() => {
    const animated = [...document.querySelectorAll<HTMLElement>('[data-sidebar-drag-animated]')];
    return {
      animated: animated.length,
      durations: [
        ...new Set(animated.map((element) => getComputedStyle(element).transitionDuration)),
      ],
    };
  });
}

function touchPressActivated(page: Page): Promise<boolean> {
  return page.evaluate(() => {
    const event = new MouseEvent('contextmenu', {
      bubbles: true,
      cancelable: true,
    });
    window.dispatchEvent(event);
    return event.defaultPrevented;
  });
}

async function waitForTouchActivation(page: Page): Promise<void> {
  await browserExpect
    .poll(() => touchPressActivated(page), {
      timeout: 3_000,
      intervals: [40],
    })
    .toBe(true);
}

function chatItem(geometry: SidebarGeometry, id: string): SidebarItem {
  const item = geometry.items.find((candidate) => candidate.id === id);
  if (!item) throw new Error(`Sidebar row ${id} is not rendered.`);
  return item;
}

function renderedChatIds(geometry: SidebarGeometry): string[] {
  return geometry.items.flatMap((item) => (item.id ? [item.id] : []));
}

function sidebarCenterX(geometry: SidebarGeometry): number {
  return (geometry.viewport.left + geometry.viewport.right) / 2;
}

function itemLabel(item: SidebarItem): string {
  return item.id ? `row ${item.id}` : item.kind;
}

function expectedShift(item: SidebarItem, source: SidebarItem, slotTop: number): number {
  if (item === source) return 0;
  if (slotTop > source.top && item.top > source.top && item.top < slotTop + source.size) {
    return -source.size;
  }
  if (slotTop < source.top && item.top >= slotTop && item.top < source.top) return source.size;
  return 0;
}

function anchoredSlotTop(
  geometry: SidebarGeometry,
  anchor: DropTarget,
  source: SidebarItem,
): number | null {
  const start = geometry.items.findIndex((item) => item.id === anchor.targetId);
  if (start < 0) return null;
  const depth = geometry.items[start]!.depth ?? 0;
  let end = start;
  while (end + 1 < geometry.items.length) {
    let next = end + 1;
    while (next < geometry.items.length && geometry.items[next]!.id === null) next += 1;
    if (next >= geometry.items.length || (geometry.items[next]!.depth ?? 0) <= depth) break;
    end = next;
  }
  const last = geometry.items[end]!;
  const top = geometry.items[start]!.top;
  const bottom = last.top + last.size;
  if (bottom <= source.top) return anchor.position === 'after' ? bottom : top;
  return anchor.position === 'after' ? bottom - source.size : top - source.size;
}

function expectedAnchorSlotTop(
  geometry: SidebarGeometry,
  sourceId: string,
  anchor: DropTarget,
): number {
  const top = anchoredSlotTop(geometry, anchor, chatItem(geometry, sourceId));
  if (top === null) throw new Error(`Missing anchor row ${anchor.targetId} for expected slot top.`);
  return top;
}

function previewProblems(
  geometry: SidebarGeometry,
  expected: PreviewExpectation,
  resting?: SidebarGeometry,
): string[] {
  const source = geometry.items.find((item) => item.id === expected.sourceId);
  if (!source) return [`row ${expected.sourceId} is not rendered`];
  const slotTop =
    expected.slotTop ??
    (expected.anchor ? anchoredSlotTop(geometry, expected.anchor, source) : source.top);
  if (slotTop === null) return [`anchor row ${expected.anchor?.targetId} is not rendered`];
  const problems: string[] = [];
  const modes = geometry.dragModes.map(({ id, mode }) => `${id}:${mode}`);
  if (
    modes.length !== 1 ||
    geometry.dragModes[0]!.id !== expected.sourceId ||
    geometry.dragModes[0]!.mode !== 'reorder'
  ) {
    problems.push(
      `drag modes ${JSON.stringify(modes)}, expected only ${expected.sourceId}:reorder`,
    );
  }
  const [slot] = geometry.slots;
  if (geometry.slots.length !== 1) {
    problems.push(`landing slots ${JSON.stringify(geometry.slots)}, expected exactly one`);
  } else if (slot.state !== expected.state || Math.abs(slot.top - slotTop) > 0.5) {
    problems.push(`landing slot ${slot.state}@${slot.top}, expected ${expected.state}@${slotTop}`);
  }
  if (slot) {
    if (source.contentInset === null) {
      problems.push(`${itemLabel(source)} has no measured content inset`);
    } else if (Math.abs(slot.inset - source.contentInset) > 0.5) {
      problems.push(`landing slot inset ${slot.inset}, expected ${source.contentInset}`);
    }
  }
  const cues = geometry.cues.map((cue) => `${cue.edge}:${cue.text}`);
  if (JSON.stringify(cues) !== JSON.stringify(expected.cues ?? [])) {
    problems.push(
      `off-screen cues ${JSON.stringify(cues)}, expected ${JSON.stringify(expected.cues ?? [])}`,
    );
  }
  const before = resting && resting.scrollTop === geometry.scrollTop ? resting : undefined;
  if (before) {
    const rendered = renderedChatIds(geometry);
    const fullyRenderedFlatList =
      before.items.every((item) => item.id !== null && (item.depth ?? 0) === 0) &&
      before.sizerHeight <= before.viewport.bottom - before.viewport.top;
    const unchanged = fullyRenderedFlatList
      ? before.items.flatMap((item) => (item.id !== null ? [item.id] : []))
      : before.items.flatMap((item) =>
          item.id !== null && rendered.includes(item.id) ? [item.id] : [],
        );
    if (rendered.join() !== unchanged.join()) {
      problems.push(`rendered rows changed order to ${rendered}, expected ${unchanged}`);
    }
  }
  for (const item of geometry.items) {
    const shift = expectedShift(item, source, slotTop);
    if (item === source && expected.lifted) {
      if (!item.lifted) problems.push(`${itemLabel(item)} is not lifted`);
      continue;
    }
    if (Math.abs(item.shift - shift) > 0.05) {
      problems.push(`${itemLabel(item)} is translated ${item.shift}px, expected ${shift}px`);
    }
    if (Math.abs(item.y - (geometry.sizerTop + item.top + shift)) > 0.75) {
      problems.push(
        `${itemLabel(item)} is drawn at ${item.y}, expected ${geometry.sizerTop + item.top + shift}`,
      );
    }
    if (item === source ? item.opacity !== 0 : item.opacity !== 1) {
      problems.push(`${itemLabel(item)} has opacity ${item.opacity}`);
    }
    const original = before?.items.find(
      (candidate) =>
        candidate.id === item.id && candidate.top === item.top && candidate.kind === item.kind,
    );
    if (original && item !== source && Math.abs(item.y - original.y - shift) > 0.75) {
      problems.push(
        `${itemLabel(item)} moved ${item.y - original.y}px since the press, expected ${shift}px`,
      );
    }
  }
  return problems;
}

function clearedProblems(geometry: SidebarGeometry): string[] {
  const problems: string[] = [];
  if (geometry.dragModes.length > 0) {
    problems.push(`drag modes ${JSON.stringify(geometry.dragModes)} remain`);
  }
  if (geometry.slots.length > 0)
    problems.push(`landing slots ${JSON.stringify(geometry.slots)} remain`);
  if (geometry.cues.length > 0)
    problems.push(`off-screen cues ${JSON.stringify(geometry.cues)} remain`);
  for (const item of geometry.items) {
    if (item.shift !== 0) problems.push(`${itemLabel(item)} is still translated ${item.shift}px`);
    if (item.opacity !== 1) problems.push(`${itemLabel(item)} still has opacity ${item.opacity}`);
  }
  return problems;
}

async function expectPreview(
  page: Page,
  drag: PreviewDrag,
  landing?: LandingExpectation,
): Promise<SidebarGeometry> {
  const expected: PreviewExpectation = {
    sourceId: drag.sourceId,
    state: landing ? 'target' : 'origin',
    anchor: landing,
    slotTop: landing?.slotTop,
    cues: landing?.cues,
    lifted: landing?.lifted,
  };
  let latest: SidebarGeometry | undefined;
  await browserExpect
    .poll(
      async () => {
        latest = await readSidebar(page);
        return previewProblems(latest, expected, drag.resting);
      },
      { timeout: 5_000 },
    )
    .toEqual([]);
  return latest!;
}

async function expectDragCleared(page: Page): Promise<void> {
  await browserExpect
    .poll(async () => clearedProblems(await readSidebar(page)), {
      timeout: 5_000,
    })
    .toEqual([]);
}

async function rowPoint(page: Page, id: string, fraction: number): Promise<SidebarPoint> {
  const geometry = await readSidebar(page);
  const item = chatItem(geometry, id);
  return {
    x: sidebarCenterX(geometry),
    y: geometry.sizerTop + item.top + item.size * fraction,
  };
}

async function pointerForVirtualCursor(
  page: Page,
  drag: SidebarDrag,
  targetId: string,
  fraction: number,
): Promise<SidebarPoint> {
  const geometry = await readSidebar(page);
  const target = chatItem(geometry, targetId);
  const virtualTop = target.top + target.size * fraction;
  return {
    x: sidebarCenterX(geometry),
    y: geometry.sizerTop + virtualTop - (drag.sourceSize / 2 - drag.grabOffset),
  };
}

async function moveDragPointer(page: Page, point: SidebarPoint): Promise<void> {
  await page.mouse.move(point.x, point.y);
}

async function beginDrag(
  page: Page,
  sourceId: string,
  options: { byTitle?: boolean; mode?: 'reorder' | 'workspace' } = {},
): Promise<SidebarDrag> {
  const { byTitle = false, mode = 'reorder' } = options;
  const row = page.locator(`[data-sidebar-virtual-row="${sourceId}"]`);
  await row.scrollIntoViewIfNeeded();
  const resting = await waitForSidebar(page, (geometry) => {
    const item = geometry.items.find((candidate) => candidate.id === sourceId);
    return (
      item !== undefined &&
      item.y >= geometry.viewport.top &&
      item.y + item.size <= geometry.viewport.bottom
    );
  });
  const item = chatItem(resting, sourceId);
  const title = byTitle ? await row.locator(TITLE_SELECTOR).boundingBox() : null;
  if (byTitle && !title) throw new Error(`Missing title of sidebar row ${sourceId}.`);
  const fraction = title ? (title.y + title.height / 2 - item.y) / item.size : 0.5;
  const point = {
    x: sidebarCenterX(resting),
    y: item.y + item.size * fraction,
  };
  await page.mouse.move(point.x, point.y);
  await page.mouse.down();
  await page.mouse.move(point.x, point.y + DRAG_START_MOVEMENT_PX);
  await row.and(page.locator(`[data-sidebar-drag-mode="${mode}"]`)).waitFor();
  const drag = {
    sourceId,
    sourceSize: item.size,
    grabOffset: item.size * fraction,
    resting,
  };
  if (mode === 'reorder') await expectPreview(page, { sourceId, resting });
  return drag;
}

async function previewTarget(
  page: Page,
  drag: SidebarDrag,
  target: LandingExpectation,
): Promise<SidebarGeometry> {
  const fraction = target.fraction ?? (target.position === 'before' ? 0.2 : 0.8);
  await moveDragPointer(page, await rowPoint(page, target.targetId, fraction));
  return expectPreview(page, drag, target);
}

async function releaseDrag(page: Page): Promise<ReorderChatResponse> {
  const [response] = await Promise.all([
    page.waitForResponse((response) => isReorderRequest(response.request()), {
      timeout: 10_000,
    }),
    page.mouse.up(),
  ]);
  const parsed = parseReorderChatResponse(await response.json());
  if (!parsed) throw new Error('Invalid chat reorder response.');
  return parsed;
}

function relativeRequest(sourceId: string, target: DropTarget): ReorderChatRequest {
  return {
    chatId: sourceId,
    placement: {
      kind: 'relative',
      referenceChatId: target.targetId,
      position: target.position,
    },
  };
}

async function dropDrag(
  fixture: ChromiumFixture,
  sourceId: string,
  options: {
    page?: Page;
    band?: PersistedChatOrderGroup;
    order?: readonly string[];
    sidebar?: readonly string[];
    server?: readonly string[];
  } = {},
): Promise<void> {
  const page = options.page ?? fixture.page;
  const band = options.band ?? 'normal';
  expect(await releaseDrag(page)).toEqual({
    success: true,
    chatId: sourceId,
    orderGroup: band,
    changed: true,
  });
  const sidebar = options.order ?? options.sidebar;
  const server = options.order ?? options.server;
  if (sidebar) await waitForSidebarOrder(page, sidebar, band);
  await expectDragCleared(page);
  if (server) expect(await serverBandOrder(fixture.integration, band)).toEqual([...server]);
}

async function waitForSidebar(
  page: Page,
  accepts: (geometry: SidebarGeometry) => boolean,
  timeout = 5_000,
): Promise<SidebarGeometry> {
  let latest: SidebarGeometry | undefined;
  await browserExpect
    .poll(
      async () => {
        latest = await readSidebar(page);
        return accepts(latest);
      },
      { timeout },
    )
    .toBe(true);
  return latest!;
}

async function cancelDragWithEscape(page: Page): Promise<void> {
  await page.keyboard.press('Escape');
  await page.mouse.up();
  await expectDragCleared(page);
}

interface RelativeDrag {
  sourceId: string;
  targetId: string;
  position: 'before' | 'after';
}

async function dragRelative(page: Page, input: RelativeDrag): Promise<ReorderChatResponse> {
  const drag = await beginDrag(page, input.sourceId);
  await previewTarget(page, drag, input);
  return releaseDrag(page);
}

function moveRelative(
  order: string[],
  input: { sourceId: string; targetId: string; position: 'before' | 'after' },
): string[] {
  const withoutSource = order.filter((chatId) => chatId !== input.sourceId);
  const targetIndex = withoutSource.indexOf(input.targetId);
  if (targetIndex === -1) throw new Error(`Missing relative reorder target: ${input.targetId}`);
  const insertionIndex = targetIndex + (input.position === 'after' ? 1 : 0);
  withoutSource.splice(insertionIndex, 0, input.sourceId);
  return withoutSource;
}

async function expectRelativeDrag(
  fixture: ChromiumFixture,
  currentOrder: string[],
  expectedRequests: ReorderChatRequest[],
  input: { sourceId: string; targetId: string; position: 'before' | 'after' },
): Promise<string[]> {
  const drag = await beginDrag(fixture.page, input.sourceId);
  await previewTarget(fixture.page, drag, input);
  expectedRequests.push(relativeRequest(input.sourceId, input));
  const expectedOrder = moveRelative(currentOrder, input);
  await dropDrag(fixture, input.sourceId, { order: expectedOrder });
  expect(capturedReorderRequests(fixture)).toEqual(expectedRequests);
  return expectedOrder;
}

async function startNewOpenAiChat(fixture: ChromiumFixture): Promise<string> {
  const content = 'native-drag-after-repeated-reorders';
  const existingIds = new Set(
    (await fixture.integration.client.listChats()).sessions.map((chat) => chat.id),
  );
  const eventCursor = fixture.integration.client.markEvents();

  await fixture.page.getByRole('button', { name: 'New Chat', exact: true }).click();
  const dialog = fixture.page.getByRole('dialog');
  await dialog.waitFor({ state: 'visible' });
  await dialog
    .getByRole('status', { name: 'Loading chat defaults...' })
    .waitFor({ state: 'detached', timeout: 20_000 });

  const modelSelector = dialog.locator('[data-slot="model-selector-trigger"]');
  await modelSelector.waitFor({ state: 'visible' });
  const selectedModel = (await modelSelector.getAttribute('title')) ?? '';
  if (
    !selectedModel.includes('Direct (Chat Completions)') ||
    !selectedModel.includes('Integration Echo')
  ) {
    await modelSelector.click();
    await fixture.page.getByRole('button', { name: 'Chat Completions', exact: true }).click();
    await fixture.page.getByRole('button', { name: 'Integration Echo', exact: true }).click();
  }

  const projectPathInput = dialog.getByRole('textbox', {
    name: 'Project Path',
  });
  if ((await projectPathInput.inputValue()) !== fixture.integration.dirs.project) {
    await projectPathInput.fill(fixture.integration.dirs.project);
  }
  await dialog.getByPlaceholder('How can I help you today?').fill(content);

  await fixture.page.waitForFunction(
    () => {
      const button = [
        ...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
      ].find(
        (candidate) =>
          (candidate.getAttribute('aria-label') || candidate.textContent?.trim()) ===
          'Start session',
      );
      return button !== undefined && !button.disabled;
    },
    undefined,
    { timeout: 20_000 },
  );
  const newChatPath = fixture.page.waitForFunction(
    (knownChatIds) => {
      const match = /^\/chat\/([^/]+)$/.exec(globalThis.location.pathname);
      if (!match?.[1]) return null;
      const chatId = decodeURIComponent(match[1]);
      return knownChatIds.includes(chatId) ? null : chatId;
    },
    [...existingIds],
    { timeout: 20_000 },
  );
  await dialog.getByRole('button', { name: 'Start session', exact: true }).click();
  const chatId = await (await newChatPath).jsonValue();
  if (typeof chatId !== 'string')
    throw new Error(`Missing new chat ID in URL: ${fixture.page.url()}`);
  await fixture.integration.client.waitForTurnTerminal(chatId, undefined, {
    afterIndex: eventCursor,
    timeoutMs: 20_000,
  });
  await dialog.waitFor({ state: 'detached' });
  return chatId;
}

async function createChats(integration: IntegrationFixture, count: number): Promise<string[]> {
  const chatIds = Array.from({ length: count }, () => integration.newChatId());
  for (const [index, chatId] of chatIds.entries()) {
    const started = await integration.client.startDirectChat({
      chatId,
      content: `native-drag-${index}`,
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
  }
  return chatIds;
}

function observeOrderExchanges(page: Page, fixture: ChromiumFixture): void {
  const exchangesByRequest = new Map<Request, OrderExchange>();
  page.on('request', (request) => {
    let exchanges: OrderExchange[];
    if (isReorderRequest(request)) {
      exchanges = fixture.reorderExchanges;
    } else if (isSortRequest(request)) {
      exchanges = fixture.sortExchanges;
    } else {
      return;
    }
    const exchange: OrderExchange = {
      request: {
        method: request.method(),
        url: request.url(),
        body: request.postData(),
      },
    };
    exchanges.push(exchange);
    exchangesByRequest.set(request, exchange);
  });
  page.on('response', async (response) => {
    const exchange = exchangesByRequest.get(response.request());
    if (!exchange) return;
    exchange.response = {
      status: response.status(),
      body: await response.text().catch(() => null),
    };
  });
}

async function withSidebarChromiumFixture<T>(
  testName: string,
  run: (fixture: ChromiumFixture) => Promise<T>,
): Promise<T> {
  return withChromiumFixture(
    testName,
    async (baseFixture) => {
      const fixture = Object.assign(baseFixture, {
        reorderExchanges: [] as OrderExchange[],
        sortExchanges: [] as OrderExchange[],
      });
      observeOrderExchanges(fixture.page, fixture);
      return run(fixture);
    },
    async (baseFixture) => {
      const fixture = baseFixture as ChromiumFixture;
      return {
        reorderExchanges: fixture.reorderExchanges,
        sortExchanges: fixture.sortExchanges,
        bodyPointerEvents: await fixture.page
          .evaluate(() => getComputedStyle(document.body).pointerEvents)
          .catch(() => null),
        sidebarOrder: await sidebarOrder(fixture.page).catch(() => []),
        serverOrder: await normalOrder(fixture.integration).catch(() => []),
        sidebarGeometry: await readSidebar(fixture.page).catch(() => null),
      };
    },
    {},
    sharedBrowser,
  );
}

interface SidebarPageOptions {
  viewport: { width: number; height: number };
  settings: Record<string, unknown>;
  isMobile?: boolean;
  hasTouch?: boolean;
}

async function withSidebarPage<T>(
  fixture: ChromiumFixture,
  options: SidebarPageOptions,
  run: (page: Page, context: BrowserContext) => Promise<T>,
): Promise<T> {
  const context = await fixture.browser.newContext({
    viewport: options.viewport,
    isMobile: options.isMobile,
    hasTouch: options.hasTouch,
    serviceWorkers: 'block',
  });
  fixture.watchBrowserErrors(context);
  try {
    await authenticateChromiumContext(context, fixture.integration);
    await context.addInitScript(seedLocalSettings, {
      allowDirectChats: true,
      ...options.settings,
    });
    const page = await context.newPage();
    page.setDefaultTimeout(20_000);
    page.setDefaultNavigationTimeout(20_000);
    observeOrderExchanges(page, fixture);
    return await run(page, context);
  } finally {
    await context.close();
  }
}

async function scrollSidebarToBottom(page: Page): Promise<SidebarGeometry> {
  const initial = await readSidebar(page);
  const viewportHeight = initial.viewport.bottom - initial.viewport.top;
  await page.locator(SIDEBAR_VIEWPORT).evaluate((element) => {
    element.scrollTop = element.scrollHeight;
  });
  return waitForSidebar(
    page,
    (geometry) => geometry.scrollTop + viewportHeight === geometry.scrollHeight,
  );
}

async function openFlatChats(
  fixture: ChromiumFixture,
  options: {
    count: number;
    viewport?: { width: number; height: number };
    settings?: Record<string, unknown>;
    openIndex?: number;
    waitForAll?: boolean;
  },
): Promise<{ ids: string[]; order: string[]; openId: string }> {
  const { page, integration } = fixture;
  if (options.viewport) await page.setViewportSize(options.viewport);
  await page.addInitScript(seedLocalSettings, {
    ...FLAT_SETTINGS,
    ...options.settings,
  });
  const ids = await createChats(integration, options.count);
  expect(ids).toHaveLength(options.count);
  const order = await normalOrder(integration);
  const openId = order[options.openIndex ?? 0]!;
  await page.goto(`${integration.garcon.baseUrl}/chat/${openId}`);
  if (options.waitForAll === false) await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
  else await waitForSidebarOrder(page, order);
  return { ids, order, openId };
}

async function openDelegatedBranches(
  fixture: ChromiumFixture,
  options: {
    extraChats?: number;
    viewport?: { width: number; height: number };
    settings?: Record<string, unknown>;
    scrollToBottom?: boolean;
  } = {},
): Promise<
  Awaited<ReturnType<typeof createSidebarDelegationFixture>> & {
    resting: SidebarGeometry;
  }
> {
  const { page, integration } = fixture;
  if (options.viewport) await page.setViewportSize(options.viewport);
  await page.addInitScript(seedLocalSettings, {
    ...NESTED_SETTINGS,
    ...options.settings,
  });
  const branches = await createSidebarDelegationFixture(integration);
  if (options.extraChats) await createChats(integration, options.extraChats);
  const { a, b, b1, a1, a2 } = branches;
  await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
  await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
  const resting = options.scrollToBottom
    ? await scrollSidebarToBottom(page)
    : await waitForSidebar(
        page,
        (geometry) => renderedChatIds(geometry).join() === [b, b1, a, a1, a2].join(),
      );
  return { ...branches, resting };
}

async function expectAnchoredArrival(
  page: Page,
  before: SidebarGeometry,
): Promise<SidebarGeometry> {
  const anchored = await waitForSidebar(
    page,
    (geometry) =>
      geometry.scrollTop === before.scrollTop + SINGLE_LINE_ROW_HEIGHT &&
      geometry.sizerHeight === before.sizerHeight + SINGLE_LINE_ROW_HEIGHT,
  );
  expect(anchored.scrollTop).toBe(before.scrollTop + SINGLE_LINE_ROW_HEIGHT);
  return anchored;
}

function scrollBandPoint(geometry: SidebarGeometry, edge: ViewportEdge): SidebarPoint {
  return {
    x: sidebarCenterX(geometry),
    y:
      edge === 'top'
        ? geometry.viewport.top + SCROLL_BAND_INSET_PX
        : geometry.viewport.bottom - SCROLL_BAND_INSET_PX,
  };
}

async function withFirstMoveSaving<T>(
  fixture: ChromiumFixture,
  input: RelativeDrag,
  run: (releaseFirstSave: () => Promise<Response>, initial: SidebarDrag) => Promise<T>,
  reject = false,
): Promise<T> {
  return withGatedFirstReorderSave(
    fixture.page,
    async (releaseFirstSave) => {
      const initial = await beginDrag(fixture.page, input.sourceId);
      await previewTarget(fixture.page, initial, input);
      await fixture.page.mouse.up();
      await browserExpect.poll(() => capturedReorderRequests(fixture).length).toBe(1);
      return run(releaseFirstSave, initial);
    },
    reject,
  );
}

async function expectWorkspaceOnlyDrag(page: Page, sourceId: string): Promise<SidebarDrag> {
  const drag = await beginDrag(page, sourceId, { mode: 'workspace' });
  const geometry = await readSidebar(page);
  expect(geometry.dragModes).toEqual([{ id: sourceId, mode: 'workspace' }]);
  expect(geometry.slots).toEqual([]);
  return drag;
}

describe('Chromium sidebar chat reorder', () => {
  test('Escape cancels a previewed sidebar reorder without persisting it', async () => {
    await withSidebarChromiumFixture('sidebar-escape-cancel', async (fixture) => {
      const { page, integration } = fixture;
      const { order: original } = await openFlatChats(fixture, { count: 4 });
      const move = {
        sourceId: original[0]!,
        targetId: original[2]!,
        position: 'after' as const,
      };
      const drag = await beginDrag(page, move.sourceId);
      const preview = await previewTarget(page, drag, move);
      expect(preview.slots[0]).toMatchObject({
        state: 'target',
        top: chatItem(drag.resting, move.targetId).top,
      });
      expect(chatItem(preview, move.targetId).y).toBe(
        chatItem(drag.resting, move.targetId).y - drag.sourceSize,
      );
      expect(await sidebarOrder(page)).toEqual(original);
      await cancelDragWithEscape(page);
      await waitForSidebarOrder(page, original);
      expect(capturedReorderRequests(fixture)).toEqual([]);
      expect(await normalOrder(integration)).toEqual(original);
      await expectRelativeDrag(fixture, original, [], {
        sourceId: move.sourceId,
        targetId: move.targetId,
        position: 'after',
      });
    });
  }, 120_000);

  test('preserves the viewport across moves, cancelled previews and rejected drops', async () => {
    await withSidebarChromiumFixture('sidebar-overflow-reorder', async (fixture) => {
      const { page, integration } = fixture;
      await page.setViewportSize({ width: 1280, height: 640 });
      await page.addInitScript(seedLocalSettings, FLAT_SETTINGS);
      await createChats(integration, 16);
      const original = await normalOrder(integration);
      await page.goto(`${integration.garcon.baseUrl}/chat/${original[0]}`);
      const viewport = page.locator(SIDEBAR_VIEWPORT);
      await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
      expect(await viewport.evaluate((el) => el.scrollHeight > el.clientHeight)).toBe(true);
      const [sourceId, secondId, thirdId] = original;
      const moved = moveRelative(original, {
        sourceId,
        targetId: thirdId,
        position: 'after',
      });
      const moves = [
        { position: 'after', targetId: thirdId, expected: moved },
        { position: 'before', targetId: secondId, expected: original },
      ] as const;
      for (const { position, targetId, expected } of moves) {
        const [refresh] = await Promise.all([
          page.waitForResponse(
            (response) =>
              response.request().method() === 'GET' &&
              new URL(response.url()).pathname === '/api/v1/chats',
          ),
          dragRelative(page, { sourceId, targetId, position }),
        ]);
        await refresh.finished();
        expect(await normalOrder(integration)).toEqual(expected);
        await page.waitForFunction(
          ({ selector, prefix }) => {
            const rows = document.querySelectorAll<HTMLElement>(selector);
            return prefix.every((id, index) => rows[index]?.dataset.sidebarVirtualRow === id);
          },
          { selector: CHAT_ROW_SELECTOR, prefix: expected.slice(0, 3) },
        );
        await expectDragCleared(page);
        expect(await viewport.evaluate((el) => el.scrollTop)).toBe(0);
      }
      expect(capturedReorderRequests(fixture)).toHaveLength(2);

      const row = (id: string) => page.locator(`[data-sidebar-virtual-row="${id}"]`);
      const topId = original[3]!;
      await row(topId).evaluate((element) => element.scrollIntoView({ block: 'start' }));
      const offset = await viewport.evaluate((el) => el.scrollTop);
      expect(offset).toBeGreaterThan(0);
      const before = await sidebarOrder(page);
      const [middleId, neighborId, targetId] = original.slice(8, 11);
      const noOpHovers = [
        { id: neighborId, heightFraction: 0.2 },
        { id: middleId, heightFraction: 0.8 },
      ];
      for (const { id, heightFraction } of noOpHovers) {
        const drag = await beginDrag(page, middleId);
        await previewTarget(page, drag, { targetId, position: 'after' });
        await moveDragPointer(page, await rowPoint(page, id, heightFraction));
        const origin = await expectPreview(page, {
          sourceId: middleId,
          resting: drag.resting,
        });
        expect(await page.locator('[data-sidebar-drop-slot="target"]').count()).toBe(0);
        expect(origin.items.every((item) => item.shift === 0)).toBe(true);
        await page.mouse.up();
        await expectDragCleared(page);
        expect(capturedReorderRequests(fixture)).toHaveLength(2);
        expect(await sidebarOrder(page)).toEqual(before);
        expect(await viewport.evaluate((el) => el.scrollTop)).toBe(offset);
      }

      await withGatedFirstReorderSave(
        page,
        async (releaseFirstSave) => {
          const rejectedDrag = await beginDrag(page, topId);
          await previewTarget(page, rejectedDrag, {
            targetId: middleId,
            position: 'after',
          });
          await row(topId).evaluate((element) => element.scrollIntoView({ block: 'start' }));
          await moveDragPointer(page, await rowPoint(page, middleId, 0.8));
          const rejectedPreview = await expectPreview(
            page,
            { sourceId: topId, resting: rejectedDrag.resting },
            { targetId: middleId, position: 'after' },
          );
          expect(chatItem(rejectedPreview, middleId).shift).toBe(-SINGLE_LINE_ROW_HEIGHT);
          await page.mouse.up();
          const optimistic = moveRelative(before, {
            sourceId: topId,
            targetId: middleId,
            position: 'after',
          });
          await browserExpect.poll(() => sidebarOrder(page)).toEqual(optimistic);
          expect(await viewport.evaluate((el) => el.scrollTop)).toBe(offset);
          expect((await releaseFirstSave()).status()).toBe(400);
        },
        true,
      );
      await page.getByText('Failed to reorder chats.', { exact: true }).waitFor();
      await browserExpect.poll(() => sidebarOrder(page)).toEqual(before);
      await expectDragCleared(page);
      expect(await viewport.evaluate((el) => el.scrollTop)).toBe(offset);
      expect(capturedReorderRequests(fixture)).toHaveLength(3);
      expect(await normalOrder(integration)).toEqual(original);
      fixture.consumeExpectedBrowserErrors([
        'console.error: Failed to load resource: the server responded with a status of 400 (Bad Request)',
      ]);
    });
  }, 120_000);

  test('keeps native dragging alive across filtered context rows', async () => {
    await withSidebarChromiumFixture('sidebar-filtered-context-reorder', async (fixture) => {
      const { page, integration } = fixture;
      await page.addInitScript(seedLocalSettings, FLAT_SETTINGS);
      const { a, b, b1 } = await createSidebarDelegationFixture(integration);
      const [c] = await createChats(integration, 1);
      if (!c) throw new Error('Expected an independent root chat.');
      for (const [id, title] of [
        [a, 'matchedsidebar a'],
        [b, 'Context parent'],
        [b1, 'matchedsidebar child'],
        [c, 'matchedsidebar c'],
      ] as const) {
        await integration.client.updateSessionName(id, title);
      }
      for (const id of [a, b, c]) {
        await integration.client.reorderChat({
          chatId: id,
          placement: { kind: 'boundary', boundary: 'bottom' },
        });
      }
      await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Configure sidebar', exact: true }).click();
      const nesting = page.getByRole('switch', {
        name: 'Nest delegated chats',
        exact: true,
      });
      expect(await nesting.isChecked()).toBe(false);
      await nesting.click();
      await page.getByRole('button', { name: 'Apply', exact: true }).click();
      await page.getByRole('button', { name: 'Search chats...', exact: true }).click();
      const search = page
        .getByRole('dialog', { name: 'Search chats...', exact: true })
        .getByRole('textbox');
      await search.fill('matchedsidebar');
      await search.press('Enter');
      await waitForSidebarOrder(page, [a, b, b1, c]);
      const contextBranch = [b, b1];

      const dragged = await beginDrag(page, c);
      await moveDragPointer(page, await rowPoint(page, b, 0.5));
      const blocked = await expectPreview(page, {
        sourceId: c,
        resting: dragged.resting,
      });
      expect(await page.locator('[data-sidebar-drop-slot="target"]').count()).toBe(0);
      for (const id of contextBranch) expect(chatItem(blocked, id).shift).toBe(0);
      expect(await sidebarOrder(page)).toEqual([a, b, b1, c]);
      await moveDragPointer(page, await rowPoint(page, a, 0.2));
      const crossed = await expectPreview(
        page,
        { sourceId: c, resting: dragged.resting },
        {
          targetId: a,
          position: 'before',
          slotTop: chatItem(dragged.resting, a).top,
        },
      );
      for (const id of contextBranch) {
        expect(chatItem(crossed, id).y).toBe(chatItem(dragged.resting, id).y + dragged.sourceSize);
      }
      await dropDrag(fixture, c, { sidebar: [c, a, b, b1] });
      expect(capturedReorderRequests(fixture)).toEqual([
        {
          chatId: c,
          placement: {
            kind: 'relative',
            referenceChatId: a,
            position: 'before',
          },
        },
      ]);
      for (const position of ['before', 'after'] as const) {
        for (const id of [a, b, c]) {
          await integration.client.reorderChat({
            chatId: id,
            placement: { kind: 'boundary', boundary: 'bottom' },
          });
        }
        await waitForSidebarOrder(page, [a, b, b1, c]);
        const sourceId = position === 'before' ? a : c;
        const targetId = position === 'before' ? c : a;
        const drag = await beginDrag(page, sourceId);
        await moveDragPointer(
          page,
          await rowPoint(page, targetId, position === 'before' ? 0.2 : 0.8),
        );
        const preview = await expectPreview(
          page,
          { sourceId, resting: drag.resting },
          {
            targetId,
            position,
            slotTop:
              position === 'before'
                ? chatItem(drag.resting, c).top - drag.sourceSize
                : chatItem(drag.resting, a).top + drag.sourceSize,
          },
        );
        for (const id of contextBranch) {
          expect(chatItem(preview, id).shift).toBe(
            position === 'before' ? -drag.sourceSize : drag.sourceSize,
          );
        }
        await dropDrag(fixture, sourceId, {
          sidebar: position === 'before' ? [b, b1, a, c] : [a, c, b, b1],
        });
        expect(capturedReorderRequests(fixture).at(-1)).toEqual(
          relativeRequest(sourceId, { targetId, position }),
        );
      }
      expect(capturedReorderRequests(fixture)).toHaveLength(3);
    });
  }, 120_000);

  test('moves whole delegated branches with one root request and retains nested priority after reload', async () => {
    await withSidebarChromiumFixture('sidebar-delegated-reorder', async (fixture) => {
      const { page, integration } = fixture;
      await page.addInitScript(seedLocalSettings, {
        sidebarSortMode: 'manual',
        sidebarNestDelegatedChats: true,
        sidebarIdleDelegateVisibility: 'unread',
        collapseDelegatedChatsByDefault: false,
      });
      const { a, b, a1, a2, b1, canonical } = await createSidebarDelegationFixture(integration);
      await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
      await waitForSidebarOrder(page, [b, b1, a, a1, a2]);
      const parentBounds = await page
        .locator(`[data-sidebar-virtual-row="${a}"] [data-slot="chat-summary-header"]`)
        .boundingBox();
      const childBounds = await page
        .locator(`[data-sidebar-virtual-row="${a1}"] [data-slot="chat-summary-header"]`)
        .boundingBox();
      expect(childBounds!.x).toBeGreaterThan(parentBounds!.x);
      const dragged = await beginDrag(page, b);
      const folded = await readSidebar(page);
      expect(renderedChatIds(folded)).toEqual([b, a, a1, a2]);
      expect(folded.slots).toMatchObject([
        {
          state: 'origin',
          top: chatItem(dragged.resting, b).top,
          height: SINGLE_LINE_ROW_HEIGHT,
          text: '+1',
        },
      ]);
      const preview = await previewTarget(page, dragged, {
        targetId: a,
        position: 'after',
      });
      expect(preview.slots[0]).toMatchObject({
        state: 'target',
        height: SINGLE_LINE_ROW_HEIGHT,
        text: '+1',
      });
      await dropDrag(fixture, b, {
        sidebar: [a, a1, a2, b, b1],
        server: [a1, a, b, b1, a2],
      });
      expect(capturedReorderRequests(fixture)).toEqual([
        {
          chatId: b,
          placement: {
            kind: 'relative',
            referenceChatId: a,
            position: 'after',
          },
        },
      ]);
      expect((await normalOrder(integration)).filter((id) => id !== b)).toEqual(
        canonical.filter((id) => id !== b),
      );

      await dragRelative(page, {
        sourceId: a2,
        targetId: a1,
        position: 'before',
      });
      await waitForSidebarOrder(page, [a, a2, a1, b, b1]);
      await page.reload();
      await waitForSidebarOrder(page, [a, a2, a1, b, b1]);

      const aRow = page.locator(`[data-sidebar-virtual-row="${a}"]`);
      await page
        .locator(`[data-sidebar-virtual-row="${a1}"] [data-slot="chat-summary-header"]`)
        .click();
      await aRow.locator('[data-slot="chat-summary-header"]').click({ button: 'right' });
      await page
        .getByRole('menuitem', {
          name: 'Collapse delegated chats',
          exact: true,
        })
        .click();
      await waitForSidebarOrder(page, [a, b, b1]);
      expect(await aRow.locator('.chat-item-root .bg-sidebar-chat-item-selected-bg').count()).toBe(
        1,
      );
      expect(await aRow.locator('[aria-current="page"]').count()).toBe(0);
      await dragRelative(page, {
        sourceId: a,
        targetId: b,
        position: 'after',
      });
      await waitForSidebarOrder(page, [b, b1, a]);
      await aRow.getByRole('button', { name: 'Chat actions', exact: true }).click();
      await page
        .getByRole('menuitem', {
          name: 'Expand delegated chats',
          exact: true,
        })
        .click();
      await waitForSidebarOrder(page, [b, b1, a, a2, a1]);
      expect(capturedReorderRequests(fixture).map((request) => request.chatId)).toEqual([b, a2, a]);
      const beforeInvalid = await normalOrder(integration);
      await page
        .locator(`[data-sidebar-virtual-row="${a1}"]`)
        .dragTo(page.locator(`[data-sidebar-virtual-row="${b1}"]`));
      expect(await normalOrder(integration)).toEqual(beforeInvalid);
      expect(capturedReorderRequests(fixture)).toHaveLength(3);

      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page
        .getByRole('menuitemcheckbox', {
          name: 'Sort by activity',
          exact: true,
        })
        .click();
      const cursor = integration.client.markEvents();
      const turn = await integration.client.runDirectChat({
        chatId: a1,
        content: 'Synthetic recent branch update',
        agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(a1, turn.turnId, {
        afterIndex: cursor,
      });
      await waitForSidebarOrder(page, [a, a1, a2, b, b1]);
      expect(await normalOrder(integration)).toEqual(beforeInvalid);
      const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
      await mkdir(artifacts, { recursive: true });
      const assertInternalIndentation = async () => {
        const geometry = await page.locator(CHAT_ROW_SELECTOR).evaluateAll((rows) =>
          rows.map((row) => {
            const button = row.querySelector<HTMLButtonElement>('.chat-item-root button')!;
            const bounds = button.getBoundingClientRect();
            const style = getComputedStyle(button);
            return {
              id: row.getAttribute('data-sidebar-virtual-row'),
              leftInset: bounds.left - row.getBoundingClientRect().left,
              width: bounds.width,
              leftPadding: style.paddingLeft,
              rightPadding: style.paddingRight,
            };
          }),
        );
        const parent = geometry.find((row) => row.id === a)!;
        const child = geometry.find((row) => row.id === a2)!;
        expect(parent.leftPadding).toBe('12px');
        expect(child.leftPadding).toBe('24px');
        expect(parent.rightPadding).toBe('8px');
        expect(child.rightPadding).toBe('8px');
        expect(parent.leftInset).toBe(0);
        expect(child.leftInset).toBe(0);
        expect(child.width).toBe(parent.width);
        expect(
          await page
            .locator(`${CHAT_ROW_SELECTOR} > [data-sidebar-virtual-row-content] > button`)
            .count(),
        ).toBe(0);
        const button = page
          .locator(`[data-sidebar-virtual-row="${a2}"] .chat-item-root button`)
          .first();
        await page.mouse.move(385, 5);
        const beforeHover = await button.evaluate((el) => getComputedStyle(el).backgroundColor);
        await button.hover({ position: { x: 4, y: 10 } });
        await page.waitForFunction(
          ({ id, before }) => {
            const el = document.querySelector(
              `[data-sidebar-virtual-row="${id}"] .chat-item-root button`,
            )!;
            return el.matches(':hover') && getComputedStyle(el).backgroundColor !== before;
          },
          { id: a2, before: beforeHover },
        );
      };
      await assertInternalIndentation();
      await page.screenshot({
        path: join(artifacts, 'sidebar-branches-desktop.png'),
      });
      await page.setViewportSize({ width: 390, height: 844 });
      await page.waitForSelector('.mobile-shell');
      await page.getByRole('button', { name: 'Menu', exact: true }).click();
      await waitForSidebarOrder(page, [a, a1, a2, b, b1]);
      await assertInternalIndentation();
      await aRow.getByRole('button', { name: 'Chat actions', exact: true }).click();
      await page
        .getByRole('menuitem', {
          name: 'Collapse delegated chats',
          exact: true,
        })
        .click();
      await waitForSidebarOrder(page, [a, b, b1]);
      await aRow.getByRole('button', { name: 'Chat actions', exact: true }).click();
      await page
        .getByRole('menuitem', {
          name: 'Expand delegated chats',
          exact: true,
        })
        .click();
      await waitForSidebarOrder(page, [a, a1, a2, b, b1]);
      await page.screenshot({
        path: join(artifacts, 'sidebar-branches-mobile.png'),
      });
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page
        .getByRole('menuitemcheckbox', {
          name: 'Sort by activity',
          checked: true,
        })
        .click();
      await waitForSidebarOrder(page, [b, b1, a, a2, a1]);
      expect(await normalOrder(integration)).toEqual(beforeInvalid);
    });
  }, 120_000);

  test('survives repeated inverse drags, chat creation, and subsequent reorder actions', async () => {
    await withSidebarChromiumFixture('sidebar-chat-reorder', async (fixture) => {
      await fixture.page.addInitScript(seedLocalSettings, FLAT_SETTINGS);
      const chatIds = await createChats(fixture.integration, 4);
      const original = await normalOrder(fixture.integration);
      expect(original).toHaveLength(chatIds.length);

      const response = await fixture.page.goto(
        `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(chatIds[0])}`,
        { waitUntil: 'domcontentloaded' },
      );
      if (!response?.ok()) throw new Error(`SPA navigation failed with ${response?.status()}.`);
      await waitForSidebarOrder(fixture.page, original);

      const sourceId = original[1];
      const neighborId = original[0];
      if (!sourceId || !neighborId) throw new Error('Expected two normal chats.');
      const expectedRequests: ReorderChatRequest[] = [];
      let expectedOrder = original;
      for (const position of ['before', 'after', 'before', 'after', 'before'] as const) {
        expectedOrder = await expectRelativeDrag(fixture, expectedOrder, expectedRequests, {
          sourceId,
          targetId: neighborId,
          position,
        });
      }

      const orderBeforeNewChat = expectedOrder;
      const newChatId = await startNewOpenAiChat(fixture);
      expectedOrder = await normalOrder(fixture.integration);
      expect(expectedOrder).toHaveLength(original.length + 1);
      expect(expectedOrder.filter((chatId) => chatId !== newChatId)).toEqual(orderBeforeNewChat);
      await waitForSidebarOrder(fixture.page, expectedOrder);

      const newChatIndex = expectedOrder.indexOf(newChatId);
      if (newChatIndex === -1) throw new Error('New chat did not enter the normal order.');
      const moveNewChatDown = newChatIndex < expectedOrder.length - 1;
      const newChatNeighbor = expectedOrder[newChatIndex + (moveNewChatDown ? 1 : -1)];
      if (!newChatNeighbor) throw new Error('New chat does not have an adjacent reorder target.');
      expectedOrder = await expectRelativeDrag(fixture, expectedOrder, expectedRequests, {
        sourceId: newChatId,
        targetId: newChatNeighbor,
        position: moveNewChatDown ? 'after' : 'before',
      });

      const popupSourceId = expectedOrder.at(-1);
      if (!popupSourceId) throw new Error('Expected a popup reorder source.');
      const popupReferenceId = expectedOrder[0];
      if (!popupReferenceId) throw new Error('Expected a popup reorder reference.');
      const popupRow = fixture.page.locator(`[data-sidebar-virtual-row="${popupSourceId}"]`);
      await popupRow.hover();
      await popupRow
        .locator('[data-slot="dropdown-menu-trigger"][aria-label="Chat actions"]')
        .click();
      const moveToTop = fixture.page.getByRole('menuitem', {
        name: 'Move to top',
        exact: true,
      });
      await moveToTop.waitFor();
      const popupResponsePromise = fixture.page.waitForResponse(
        (popupResponse) => isReorderRequest(popupResponse.request()),
        { timeout: 10_000 },
      );
      await moveToTop.click();
      const popupResponse = parseReorderChatResponse(await (await popupResponsePromise).json());
      expect(popupResponse).toEqual({
        success: true,
        chatId: popupSourceId,
        orderGroup: 'normal',
        changed: true,
      });
      expectedRequests.push({
        chatId: popupSourceId,
        placement: {
          kind: 'relative',
          referenceChatId: popupReferenceId,
          position: 'before',
        },
      });
      expect(capturedReorderRequests(fixture)).toEqual(expectedRequests);

      const movedToTop = [
        popupSourceId,
        ...expectedOrder.filter((chatId) => chatId !== popupSourceId),
      ];
      await waitForSidebarOrder(fixture.page, movedToTop);
      expect(await normalOrder(fixture.integration)).toEqual(movedToTop);

      const creationOrder = await expectedNormalOrder(fixture.integration, 'created');
      const creationResponse = await applySortPreset(fixture.page, 'By creation time');
      expect(creationResponse).toEqual({
        success: true,
        sortKey: 'created',
        changed: true,
      });
      expect(capturedSortRequests(fixture)).toEqual([{ sortKey: 'created' }]);
      await fixture.page.getByText('Chats reordered.', { exact: true }).waitFor();
      await waitForSidebarOrder(fixture.page, creationOrder);
      expect(await normalOrder(fixture.integration)).toEqual(creationOrder);

      const activitySourceId = creationOrder.at(-1);
      if (!activitySourceId) throw new Error('Expected an activity sort source.');
      const eventCursor = fixture.integration.client.markEvents();
      const continued = await fixture.integration.client.runDirectChat({
        chatId: activitySourceId,
        content: 'activity-sort-follow-up',
        agent: fixture.integration.directAgents.openAi,
      });
      await fixture.integration.client.waitForTurnTerminal(activitySourceId, continued.turnId, {
        afterIndex: eventCursor,
      });
      const activityOrder = await expectedNormalOrder(fixture.integration, 'activity');
      expect(activityOrder).not.toEqual(creationOrder);

      const activityResponse = await applySortPreset(fixture.page, 'By activity');
      expect(activityResponse).toEqual({
        success: true,
        sortKey: 'activity',
        changed: true,
      });
      expect(capturedSortRequests(fixture)).toEqual([
        { sortKey: 'created' },
        { sortKey: 'activity' },
      ]);
      await waitForSidebarOrder(fixture.page, activityOrder);
      expect(await normalOrder(fixture.integration)).toEqual(activityOrder);

      await fixture.page.getByRole('button', { name: 'More actions', exact: true }).click();
      await fixture.page
        .getByRole('menuitemcheckbox', {
          name: 'Sort by activity',
          exact: true,
        })
        .click();
      await fixture.page.getByRole('button', { name: 'More actions', exact: true }).click();
      await fixture.page
        .getByRole('menuitemcheckbox', {
          name: 'Sort by activity',
          checked: true,
        })
        .waitFor();
      expect(
        await fixture.page.getByRole('menuitem', { name: 'Reorder chats', exact: true }).count(),
      ).toBe(0);
    });
  }, 120_000);
});

describe('Chromium sidebar chat reorder projections', () => {
  for (const [layout, rowHeight] of [
    ['single-line', SINGLE_LINE_ROW_HEIGHT],
    ['compact', COMPACT_ROW_HEIGHT],
    ['detailed', DETAILED_ROW_HEIGHT],
  ] as const) {
    test(`moves a chat by its title across one and two rows either way in the ${layout} layout`, async () => {
      await withSidebarChromiumFixture(`sidebar-title-grab-${layout}`, async (fixture) => {
        const { page, integration } = fixture;
        await page.addInitScript(seedLocalSettings, {
          sidebarSortMode: 'manual',
          sidebarNestDelegatedChats: false,
          sidebarChatItemLayout: layout,
        });
        await createChats(integration, 6);
        const order = await normalOrder(integration);
        const [first, second, third, fourth, fifth, sixth] = order;
        if (!first || !second || !third || !fourth || !fifth || !sixth) {
          throw new Error('Expected six chats to reorder.');
        }
        const sourceId = first;
        await page.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
        await waitForSidebarOrder(page, order);
        await page.evaluate(async () => {
          await document.fonts.ready;
        });
        const measured = await readSidebar(page);
        expect(chatItem(measured, sourceId).size).toBe(rowHeight);
        expect(chatItem(measured, second).size).toBe(rowHeight);
        expect(
          await page
            .locator(CHAT_ROW_SELECTOR)
            .evaluateAll((rows) =>
              rows.every((row) => (row as HTMLElement).classList.contains('cursor-grab')),
            ),
        ).toBe(true);

        const downward = await beginDrag(page, sourceId, { byTitle: true });
        expect(downward.sourceSize).toBe(rowHeight);
        const titleFraction = downward.grabOffset / downward.sourceSize;
        if (layout === 'compact') {
          expect(titleFraction).toBeGreaterThan(0);
          expect(titleFraction).toBeLessThan(1);
        } else {
          expect(titleFraction).toBeCloseTo(layout === 'detailed' ? 0.2 : 0.5, 1);
        }
        await moveDragPointer(page, await pointerForVirtualCursor(page, downward, second, 0.25));
        await expectPreview(page, { sourceId, resting: downward.resting });
        await moveDragPointer(page, await pointerForVirtualCursor(page, downward, second, 0.35));
        const entered = await expectPreview(
          page,
          { sourceId, resting: downward.resting },
          { targetId: second, position: 'after' },
        );
        expect(chatItem(entered, second).y).toBe(chatItem(downward.resting, second).y - rowHeight);
        await dropDrag(fixture, sourceId, {
          order: [second, first, third, fourth, fifth, sixth],
        });

        const upward = await beginDrag(page, sourceId, { byTitle: true });
        await moveDragPointer(page, await pointerForVirtualCursor(page, upward, second, 0.75));
        await expectPreview(page, { sourceId, resting: upward.resting });
        await moveDragPointer(page, await pointerForVirtualCursor(page, upward, second, 0.65));
        await expectPreview(
          page,
          { sourceId, resting: upward.resting },
          { targetId: second, position: 'before' },
        );
        await cancelDragWithEscape(page);
        await waitForSidebarOrder(page, [second, first, third, fourth, fifth, sixth]);

        const titleMoves = [
          {
            targetId: fourth,
            position: 'after',
            order: [second, third, fourth, first, fifth, sixth],
          },
          {
            targetId: fourth,
            position: 'before',
            order: [second, third, first, fourth, fifth, sixth],
          },
          {
            targetId: second,
            position: 'before',
            order: [first, second, third, fourth, fifth, sixth],
          },
        ] as const;
        for (const { targetId, position, order: expected } of titleMoves) {
          const drag = await beginDrag(page, sourceId, { byTitle: true });
          await previewTarget(page, drag, {
            targetId,
            position,
            fraction: drag.grabOffset / drag.sourceSize,
          });
          await dropDrag(fixture, sourceId, { order: expected });
        }

        const trailing = await beginDrag(page, sourceId, { byTitle: true });
        const beforeTrailing = await readSidebar(page);
        const last = chatItem(beforeTrailing, sixth);
        await moveDragPointer(page, {
          x: sidebarCenterX(beforeTrailing),
          y: beforeTrailing.sizerTop + last.top + last.size + rowHeight * 2,
        });
        const pastEnd = await expectPreview(
          page,
          { sourceId, resting: trailing.resting },
          { targetId: sixth, position: 'after' },
        );
        expect(chatItem(pastEnd, sixth).y).toBe(chatItem(trailing.resting, sixth).y - rowHeight);
        await dropDrag(fixture, sourceId, {
          order: [second, third, fourth, fifth, sixth, first],
        });
        await page.reload();
        await waitForSidebarOrder(page, [second, third, fourth, fifth, sixth, first]);
        expect(capturedReorderRequests(fixture)).toEqual([
          {
            chatId: first,
            placement: {
              kind: 'relative',
              referenceChatId: second,
              position: 'after',
            },
          },
          {
            chatId: first,
            placement: {
              kind: 'relative',
              referenceChatId: fourth,
              position: 'after',
            },
          },
          {
            chatId: first,
            placement: {
              kind: 'relative',
              referenceChatId: fourth,
              position: 'before',
            },
          },
          {
            chatId: first,
            placement: {
              kind: 'relative',
              referenceChatId: second,
              position: 'before',
            },
          },
          {
            chatId: first,
            placement: {
              kind: 'relative',
              referenceChatId: sixth,
              position: 'after',
            },
          },
        ]);
      });
    }, 120_000);
  }

  test('folds an expanded branch while it is dragged and restores it after a drop or Escape', async () => {
    await withSidebarChromiumFixture('sidebar-branch-fold', async (fixture) => {
      const { page, integration } = fixture;
      const { a, b, a1, a2, b1, resting } = await openDelegatedBranches(fixture);
      const order = [b, b1, a, a1, a2];
      const droppedOrder = [a, a1, a2, b, b1];
      expect(resting.scrollTop).toBe(0);
      expect(resting.sizerHeight).toBeLessThan(resting.viewport.bottom - resting.viewport.top);

      const cancelled = await beginDrag(page, a);
      expect(renderedChatIds(await readSidebar(page))).toEqual([b, b1, a]);
      expect((await readSidebar(page)).slots).toMatchObject([
        {
          state: 'origin',
          top: chatItem(cancelled.resting, a).top,
          height: SINGLE_LINE_ROW_HEIGHT,
          text: '+2',
        },
      ]);
      const preview = await previewTarget(page, cancelled, {
        targetId: b,
        position: 'before',
      });
      expect(preview.slots[0]).toMatchObject({
        state: 'target',
        height: SINGLE_LINE_ROW_HEIGHT,
        text: '+2',
      });
      await cancelDragWithEscape(page);
      await waitForSidebarOrder(page, order);
      expect(await normalOrder(integration)).toEqual([a1, b, a, b1, a2]);
      expect(capturedReorderRequests(fixture)).toEqual([]);

      const trailing = await beginDrag(page, b);
      const folded = await readSidebar(page);
      expect(renderedChatIds(folded)).toEqual([b, a, a1, a2]);
      const last = chatItem(folded, a2);
      const lastBottom = folded.sizerTop + last.top + last.size;
      await moveDragPointer(page, {
        x: sidebarCenterX(folded),
        y: (lastBottom + folded.viewport.bottom) / 2,
      });
      for (let sample = 0; sample < 3; sample += 1) {
        const stable = await expectPreview(
          page,
          { sourceId: b, resting: trailing.resting },
          { targetId: a, position: 'after' },
        );
        expect(stable.slots[0]).toMatchObject({ state: 'target', text: '+1' });
        expect(stable.scrollTop).toBe(0);
        await observeAnimationFrames(page, 9);
      }
      await dropDrag(fixture, b, {
        sidebar: droppedOrder,
        server: [a1, a, b, b1, a2],
      });
      await page.reload();
      await waitForSidebarOrder(page, droppedOrder);

      const dropped = await beginDrag(page, a);
      await previewTarget(page, dropped, { targetId: b, position: 'after' });
      await dropDrag(fixture, a, {
        sidebar: order,
        server: [a1, b, a, b1, a2],
      });
      await page.reload();
      await waitForSidebarOrder(page, order);
      expect(capturedReorderRequests(fixture)).toEqual([
        relativeRequest(b, { targetId: a, position: 'after' }),
        relativeRequest(a, { targetId: b, position: 'after' }),
      ]);
    });
  }, 120_000);

  test('shifts a tall expanded peer as one block, cues an off-screen landing and ignores its nested headers', async () => {
    await withSidebarChromiumFixture('sidebar-tall-peer', async (fixture) => {
      const { page, integration } = fixture;
      await page.setViewportSize({ width: 1280, height: 420 });
      await page.addInitScript(seedLocalSettings, {
        sidebarSortMode: 'manual',
        sidebarNestDelegatedChats: true,
        sidebarHideIdleDelegatedChats: false,
        collapseDelegatedChatsByDefault: false,
        sidebarGroupingFields: [{ field: 'project', enabled: true }],
      });
      const { a, b, a1, a2, b1 } = await createSidebarDelegationFixture(integration);
      await integration.client.updateSessionName(a, 'Tall peer');
      const nestedProject = join(integration.dirs.project, 'nested-project');
      await mkdir(nestedProject);
      await integration.client.updateProjectPath({
        chatId: a2,
        projectPath: nestedProject,
      });
      await createChats(integration, 4);
      await page.goto(`${integration.garcon.baseUrl}/chat/${b}`);
      await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
      const resting = await waitForSidebar(
        page,
        (geometry) => renderedChatIds(geometry).length === 9,
      );
      expect(renderedChatIds(resting).slice(-5)).toEqual([b, b1, a, a1, a2]);
      expect(resting.items.filter((item) => item.kind === 'project-header')).toHaveLength(3);
      const branch = [b, b1, a, a1, a2];
      const expected = [
        ...renderedChatIds(resting).filter((id) => !branch.includes(id)),
        a,
        a1,
        a2,
        b,
        b1,
      ];

      const drag = await beginDrag(page, b);
      expect(renderedChatIds(await readSidebar(page))).not.toContain(b1);
      const cues = ['bottom:Drop after Tall peer'];
      await moveDragPointer(page, await rowPoint(page, a, 0.6));
      const entered = await expectPreview(
        page,
        { sourceId: b, resting: drag.resting },
        { targetId: a, position: 'after', cues: cues },
      );
      const peerStart = entered.items.indexOf(chatItem(entered, a));
      const peerBranch = entered.items.slice(peerStart, peerStart + 5);
      const restingStart = drag.resting.items.indexOf(chatItem(drag.resting, a));
      const restingBranch = drag.resting.items.slice(restingStart, restingStart + 5);
      expect(peerBranch.map(({ kind, id }) => [kind, id])).toEqual(
        restingBranch.map(({ kind, id }) => [kind, id]),
      );
      expect(peerBranch.map((item) => item.kind)).toEqual([
        'chat',
        'project-header',
        'chat',
        'project-header',
        'chat',
      ]);
      for (const [index, item] of peerBranch.entries()) {
        expect(item.y).toBe(restingBranch[index]!.y - SINGLE_LINE_ROW_HEIGHT * 2);
      }
      expect(entered.slots[0]!.top).toBeGreaterThanOrEqual(
        entered.viewport.bottom - entered.sizerTop,
      );
      expect(entered.cues[0]!.bottom).toBeCloseTo(entered.viewport.bottom, 0);

      const nestedHeader = peerBranch[1]!;
      await moveDragPointer(page, {
        x: sidebarCenterX(entered),
        y: entered.sizerTop + nestedHeader.top + nestedHeader.size / 2,
      });
      await expectPreview(
        page,
        { sourceId: b, resting: drag.resting },
        {
          targetId: a,
          position: 'after',
          slotTop: entered.slots[0]!.top,
          cues,
        },
      );
      expect(await page.locator('[data-sidebar-drop-slot="origin"]').count()).toBe(0);
      await dropDrag(fixture, b, { sidebar: expected });

      const trailing = await createChats(integration, 5);
      for (const id of trailing) {
        await integration.client.reorderChat({
          chatId: id,
          placement: { kind: 'boundary', boundary: 'bottom' },
        });
      }
      const settled = await waitForSidebar(
        page,
        (geometry) => renderedChatIds(geometry).slice(-5).join() === trailing.join(),
      );
      const ids = renderedChatIds(settled);
      await page.locator(SIDEBAR_VIEWPORT).evaluate(
        (element, top) => {
          element.scrollTop = top;
        },
        chatItem(settled, a).top + 60,
      );
      const upward = await beginDrag(page, b);
      const peerRows = peerBranch.filter((item) => item.id !== null).map((item) => item.id!);
      await moveDragPointer(page, await rowPoint(page, a2, 0.4));
      const above = await expectPreview(
        page,
        { sourceId: b, resting: upward.resting },
        {
          targetId: a,
          position: 'before',
          cues: ['top:Drop before Tall peer'],
        },
      );
      expect(above.cues[0]!.top).toBeCloseTo(above.viewport.top, 0);
      for (const id of peerRows) expect(chatItem(above, id).shift).toBe(upward.sourceSize);
      await dropDrag(fixture, b, {
        sidebar: [
          ...ids.slice(0, ids.indexOf(a)),
          b,
          b1,
          ...peerRows,
          ...ids.slice(ids.indexOf(b1) + 1),
        ],
      });
    });
  }, 120_000);

  test('keeps the scroll offset when a branch near the bottom folds away', async () => {
    await withSidebarChromiumFixture('sidebar-fold-scroll', async (fixture) => {
      const { page } = fixture;
      const { a, b, a1, a2, b1, resting } = await openDelegatedBranches(fixture, {
        extraChats: 12,
        viewport: { width: 1280, height: 520 },
        scrollToBottom: true,
      });
      const viewportHeight = resting.viewport.bottom - resting.viewport.top;
      expect(renderedChatIds(resting).slice(-5)).toEqual([b, b1, a, a1, a2]);
      const foldedSize = resting.sizerHeight - SINGLE_LINE_ROW_HEIGHT;
      expect(foldedSize).toBeLessThan(resting.scrollTop + viewportHeight);
      const expected = [...renderedChatIds(resting).slice(0, -5), a, a1, a2, b, b1];

      await beginDrag(page, b);
      const folded = await readSidebar(page);
      expect(folded.sizerHeight).toBe(foldedSize);
      expect(folded.scrollTop).toBe(resting.scrollTop);
      expect(folded.listHeight).toBe(resting.listHeight);
      await cancelDragWithEscape(page);
      const restored = await readSidebar(page);
      expect(restored.scrollTop).toBe(resting.scrollTop);
      expect(restored.sizerHeight).toBe(resting.sizerHeight);

      const dropped = await beginDrag(page, b);
      await previewTarget(page, dropped, { targetId: a, position: 'after' });
      await dropDrag(fixture, b, { sidebar: expected });
      expect((await readSidebar(page)).scrollTop).toBe(resting.scrollTop);
    });
  }, 120_000);

  test('pins a dragged row past overscan while edge scrolling and cleans up on Escape or drop', async () => {
    await withSidebarChromiumFixture('sidebar-edge-scroll', async (fixture) => {
      const { page, integration } = fixture;
      await page.setViewportSize({ width: 1280, height: 520 });
      await page.addInitScript(seedLocalSettings, FLAT_SETTINGS);
      await createChats(integration, 26);
      const order = await normalOrder(integration);
      const [sourceId, neighborId, aboveBottomId, bottomSourceId] = [
        order[0],
        order[1],
        order[22],
        order[23],
      ];
      if (!sourceId || !neighborId || !aboveBottomId || !bottomSourceId) {
        throw new Error('Expected a long chat list.');
      }
      await page.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
      await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
      const edgePoint = (geometry: SidebarGeometry): SidebarPoint => ({
        x: sidebarCenterX(geometry),
        y: geometry.viewport.bottom - SCROLL_BAND_INSET_PX,
      });

      const escaped = await beginDrag(page, sourceId);
      const source = await page.locator(`[data-sidebar-virtual-row="${sourceId}"]`).elementHandle();
      if (!source) throw new Error('Missing dragged row.');
      await moveDragPointer(page, edgePoint(escaped.resting));
      const scrolled = await waitForSidebar(
        page,
        (geometry) => geometry.scrollTop >= 12 * SINGLE_LINE_ROW_HEIGHT,
        10_000,
      );
      expect(await source.evaluate((element) => element.isConnected)).toBe(true);
      expect(await page.locator(`[data-sidebar-virtual-row="${neighborId}"]`).count()).toBe(0);
      expect(scrolled.dragModes).toEqual([{ id: sourceId, mode: 'reorder' }]);
      expect(scrolled.slots).toHaveLength(1);
      await cancelDragWithEscape(page);
      expect(await normalOrder(integration)).toEqual(order);
      expect(capturedReorderRequests(fixture)).toEqual([]);

      const upward = await beginDrag(page, bottomSourceId);
      const bottomSource = await page
        .locator(`[data-sidebar-virtual-row="${bottomSourceId}"]`)
        .elementHandle();
      if (!bottomSource) throw new Error('Missing dragged row.');
      await moveDragPointer(page, {
        x: sidebarCenterX(upward.resting),
        y: upward.resting.viewport.top + SCROLL_BAND_INSET_PX,
      });
      await waitForSidebar(page, (geometry) => geometry.scrollTop === 0, 10_000);
      expect(await bottomSource.evaluate((element) => element.isConnected)).toBe(true);
      expect(await page.locator(`[data-sidebar-virtual-row="${aboveBottomId}"]`).count()).toBe(0);
      await expectPreview(
        page,
        { sourceId: bottomSourceId, resting: upward.resting },
        { targetId: sourceId, position: 'before', slotTop: 0 },
      );
      await dropDrag(fixture, bottomSourceId, {
        server: [bottomSourceId, ...order.filter((id) => id !== bottomSourceId)],
      });
      expect((await sidebarOrder(page)).at(0)).toBe(bottomSourceId);
    });
  }, 120_000);

  test('hides Back to top during a drag and stays droppable over the scrollbar strip', async () => {
    await withSidebarChromiumFixture('sidebar-drag-overlays', async (fixture) => {
      const { page, integration } = fixture;
      await page.setViewportSize({ width: 1280, height: 520 });
      await page.addInitScript(seedLocalSettings, FLAT_SETTINGS);
      await createChats(integration, 26);
      const order = await normalOrder(integration);
      const expectScrollbar = async (
        page: Page,
        pointerEvents: 'none' | 'auto',
      ): Promise<SidebarGeometry> => {
        const geometry = await waitForSidebar(
          page,
          (candidate) =>
            candidate.scrollbar.mounted && candidate.scrollbar.pointerEvents === pointerEvents,
        );
        expect(geometry.scrollbar).toEqual({
          mounted: true,
          vertical: true,
          pointerEvents,
        });
        return geometry;
      };
      await page.goto(`${integration.garcon.baseUrl}/chat/${order[0]}`);
      await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
      await page.locator(SIDEBAR_VIEWPORT).evaluate((element) => {
        element.scrollTop = element.scrollHeight;
      });
      const pill = page.locator('[data-sidebar-back-to-top]');
      await browserExpect(pill).toBeVisible();
      const pillBox = await pill.boundingBox();
      if (!pillBox) throw new Error('Missing Back to top geometry.');
      const scrolled = await readSidebar(page);
      const sourceIndex = Math.round(order.length * 0.77);
      const sourceId = order[sourceIndex]!;
      const aboveId = order[sourceIndex - 2]!;
      const drag = await beginDrag(page, sourceId);
      expect(await pill.count()).toBe(0);
      await expectScrollbar(page, 'none');

      await moveDragPointer(page, {
        x: pillBox.x + pillBox.width / 2,
        y: pillBox.y + pillBox.height / 2,
      });
      const overPill = await waitForSidebar(
        page,
        (geometry) => geometry.scrollTop < scrolled.scrollTop - 20,
      );
      expect(await pill.count()).toBe(0);
      expect(overPill.backToTop).toBe(0);
      expect(overPill.dragModes).toEqual([{ id: sourceId, mode: 'reorder' }]);
      expect(overPill.slots).toHaveLength(1);
      const afterPill = moveRelative(order, {
        sourceId,
        targetId: aboveId,
        position: 'before',
      });
      await previewTarget(page, drag, {
        targetId: aboveId,
        position: 'before',
      });
      await dropDrag(fixture, sourceId, { server: afterPill });
      expect(await pill.count()).toBe(1);
      await expectScrollbar(page, 'auto');

      await withSidebarPage(
        fixture,
        {
          viewport: { width: 1280, height: 520 },
          settings: { ...FLAT_SETTINGS, chatListDock: 'right' },
        },
        async (strip) => {
          await strip.goto(`${integration.garcon.baseUrl}/chat/${order[0]}`);
          await strip.locator(CHAT_ROW_SELECTOR).first().waitFor();
          const stripSourceId = order[0];
          const stripTargetId = order[2];
          if (!stripSourceId || !stripTargetId)
            throw new Error('Expected chats around the scrollbar.');
          const stripDrag = await beginDrag(strip, stripSourceId);
          const geometry = await readSidebar(strip);
          const viewportBox = await strip.locator(SIDEBAR_VIEWPORT).boundingBox();
          const scrollbarBox = await strip.locator(SIDEBAR_SCROLLBAR).boundingBox();
          const windowWidth = await strip.evaluate(() => window.innerWidth);
          if (!viewportBox || !scrollbarBox)
            throw new Error('Missing right-dock scrollbar geometry.');
          expect(viewportBox.x).toBeGreaterThan(windowWidth / 2);
          expect(scrollbarBox.height).toBeGreaterThan(scrollbarBox.width);
          const stripTarget = chatItem(geometry, stripTargetId);
          await moveDragPointer(strip, {
            x: scrollbarBox.x + scrollbarBox.width / 2,
            y: geometry.sizerTop + stripTarget.top + stripTarget.size * 0.8,
          });
          await expectPreview(
            strip,
            { sourceId: stripSourceId, resting: stripDrag.resting },
            { targetId: stripTargetId, position: 'after' },
          );
          const overStrip = await expectScrollbar(strip, 'none');
          expect(chatItem(overStrip, stripTargetId).y).toBe(
            chatItem(stripDrag.resting, stripTargetId).y - SINGLE_LINE_ROW_HEIGHT,
          );
          await dropDrag(fixture, stripSourceId, {
            page: strip,
            server: moveRelative(afterPill, {
              sourceId: stripSourceId,
              targetId: stripTargetId,
              position: 'after',
            }),
          });
          await expectScrollbar(strip, 'auto');
        },
      );
    });
  }, 120_000);

  test('re-arms a drag that starts while an earlier reorder is still saving', async () => {
    await withSidebarChromiumFixture('sidebar-reorder-busy-rearm', async (fixture) => {
      const { page } = fixture;
      const { order } = await openFlatChats(fixture, { count: 4 });
      const first = order[0]!,
        second = order[1]!,
        third = order[2]!,
        fourth = order[3]!;
      await withFirstMoveSaving(
        fixture,
        { sourceId: first, targetId: second, position: 'after' },
        async (releaseFirstSave) => {
          await waitForSidebarOrder(page, [second, first, third, fourth]);

          const waiting = await expectWorkspaceOnlyDrag(page, fourth);
          expect((await releaseFirstSave()).ok()).toBe(true);
          await page
            .locator(`[data-sidebar-virtual-row="${fourth}"][data-sidebar-drag-mode="reorder"]`)
            .waitFor();
          await moveDragPointer(page, await rowPoint(page, third, 0.2));
          await expectPreview(
            page,
            { sourceId: fourth, resting: waiting.resting },
            { targetId: third, position: 'before' },
          );
          await dropDrag(fixture, fourth, {
            order: [second, first, fourth, third],
          });
          expect(capturedReorderRequests(fixture)).toEqual([
            {
              chatId: first,
              placement: {
                kind: 'relative',
                referenceChatId: second,
                position: 'after',
              },
            },
            {
              chatId: fourth,
              placement: {
                kind: 'relative',
                referenceChatId: third,
                position: 'before',
              },
            },
          ]);
        },
      );
    });
  }, 120_000);

  test('re-arms a waiting drag on the rolled-back order after the first save is rejected', async () => {
    await withSidebarChromiumFixture('sidebar-reorder-rejected-rearm', async (fixture) => {
      const { page } = fixture;
      const { order } = await openFlatChats(fixture, { count: 4 });
      const first = order[0]!,
        second = order[1]!,
        third = order[2]!,
        fourth = order[3]!;
      await withFirstMoveSaving(
        fixture,
        { sourceId: first, targetId: second, position: 'after' },
        async (releaseFirstSave, initial) => {
          await waitForSidebarOrder(page, [second, first, third, fourth]);

          await expectWorkspaceOnlyDrag(page, fourth);
          await moveDragPointer(page, await rowPoint(page, second, 0.2));
          const rejected = await releaseFirstSave();
          expect(rejected.status()).toBe(400);
          expect(await rejected.json()).toMatchObject({
            errorCode: 'VALIDATION_FAILED',
          });
          await page.getByText('Failed to reorder chats.', { exact: true }).waitFor();
          await waitForSidebarOrder(page, order);
          expect(await normalOrder(fixture.integration)).toEqual(order);
          await page
            .locator(`[data-sidebar-virtual-row="${fourth}"][data-sidebar-drag-mode="reorder"]`)
            .waitFor();
          await expectPreview(
            page,
            { sourceId: fourth, resting: initial.resting },
            { targetId: first, position: 'before' },
          );
          const expected = [fourth, first, second, third];
          await dropDrag(fixture, fourth, { order: expected });
          expect(capturedReorderRequests(fixture)).toEqual([
            {
              chatId: first,
              placement: {
                kind: 'relative',
                referenceChatId: second,
                position: 'after',
              },
            },
            {
              chatId: fourth,
              placement: {
                kind: 'relative',
                referenceChatId: first,
                position: 'before',
              },
            },
          ]);
          fixture.consumeExpectedBrowserErrors([
            'console.error: Failed to load resource: the server responded with a status of 400 (Bad Request)',
          ]);
        },
        true,
      );
    });
  }, 120_000);

  test('keeps an active reorder through unrelated chat updates in another group', async () => {
    await withSidebarChromiumFixture('sidebar-reorder-live-update', async (fixture) => {
      const { page, integration } = fixture;
      await page.addInitScript(seedLocalSettings, {
        sidebarSortMode: 'manual',
        sidebarNestDelegatedChats: false,
        sidebarGroupingFields: [{ field: 'project', enabled: true }],
      });
      const chats = await createChats(integration, 5);
      const groupProject = join(integration.dirs.project, 'z-dragged-group');
      await mkdir(groupProject);
      const dragged = chats.slice(0, 3);
      for (const id of dragged) {
        await integration.client.updateProjectPath({
          chatId: id,
          projectPath: groupProject,
        });
      }
      const order = await normalOrder(integration);
      const sourceId = dragged[0]!;
      const targetId = dragged[2]!;
      const unrelated = chats[3]!;
      await page.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
      await waitForSidebarOrder(page, order);
      await browserExpect(page.locator('[data-sidebar-project-collapse-key]')).toHaveCount(2);

      const drag = await beginDrag(page, sourceId);
      const preview = await previewTarget(page, drag, {
        targetId,
        position: 'before',
      });
      const pointer = await rowPoint(page, targetId, 0.2);
      await integration.client.updateSessionName(unrelated, 'Renamed in another group');
      await browserExpect(
        page.locator(`[data-sidebar-virtual-row="${unrelated}"] ${TITLE_SELECTOR}`),
      ).toContainText('Renamed in another group');
      const workingIndicator = page.locator(
        `[data-sidebar-virtual-row="${unrelated}"] [data-slot="chat-activity-indicator"][data-status="working"]`,
      );
      await browserExpect(workingIndicator).toHaveCount(0);
      const cursor = integration.client.markEvents();
      const held = integration.fakeProviders.openAi.holdNext({
        lastUserText: 'Synthetic status change elsewhere',
      });
      const turn = await integration.client.runDirectChat({
        chatId: unrelated,
        content: 'Synthetic status change elsewhere',
        agent: integration.directAgents.openAi,
      });
      try {
        await held.received;
        await browserExpect(workingIndicator).toBeVisible();
        await expectPreview(
          page,
          { sourceId },
          { targetId, position: 'before', slotTop: preview.slots[0]!.top },
        );
      } finally {
        held.releaseText('Synthetic status complete');
      }
      await integration.client.waitForTurnTerminal(unrelated, turn.turnId, {
        afterIndex: cursor,
      });
      await browserExpect(workingIndicator).toHaveCount(0);
      const [arrivedId] = await createChats(integration, 1);
      if (!arrivedId) throw new Error('Expected the arriving chat.');
      await browserExpect(page.locator(`[data-sidebar-virtual-row="${arrivedId}"]`)).toBeAttached();
      const grown = await readSidebar(page);
      expect(grown.dragModes).toEqual([{ id: sourceId, mode: 'reorder' }]);
      expect(grown.slots).toHaveLength(1);
      await moveDragPointer(page, pointer);
      const shifted = await expectPreview(page, { sourceId });
      expect(shifted.slots[0]!.top).toBe(chatItem(preview, sourceId).top + SINGLE_LINE_ROW_HEIGHT);
      await moveDragPointer(page, await rowPoint(page, targetId, 0.2));
      const refreshed = await expectPreview(page, { sourceId }, { targetId, position: 'before' });
      expect(refreshed.slots[0]!.top).toBe(preview.slots[0]!.top + SINGLE_LINE_ROW_HEIGHT);
      await dropDrag(fixture, sourceId, {
        server: [arrivedId, ...moveRelative(order, { sourceId, targetId, position: 'before' })],
      });
    });
  }, 120_000);

  test('drags without reordering under a derived sort', async () => {
    await withSidebarChromiumFixture('sidebar-recent-workspace-drag', async (fixture) => {
      const { page, integration } = fixture;
      await page.setViewportSize({ width: 1280, height: 520 });
      await page.addInitScript(seedLocalSettings, {
        sidebarSortMode: 'recent',
        sidebarNestDelegatedChats: false,
      });
      await createChats(integration, 26);
      const order = await normalOrder(integration);
      const [sourceId, targetId] = [order[0]!, order[2]!];
      await page.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
      await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
      expect(
        await page
          .locator(CHAT_ROW_SELECTOR)
          .evaluateAll((rows) =>
            rows.every(
              (row) =>
                !(row as HTMLElement).classList.contains('cursor-grab') &&
                getComputedStyle(row as HTMLElement).cursor !== 'grab',
            ),
          ),
      ).toBe(true);
      await beginDrag(page, sourceId, { mode: 'workspace' });
      await moveDragPointer(page, await rowPoint(page, targetId, 0.8));
      const geometry = await readSidebar(page);
      expect(geometry.dragModes).toEqual([{ id: sourceId, mode: 'workspace' }]);
      expect(await page.locator('[data-sidebar-drop-slot]').count()).toBe(0);
      expect(geometry.items.every((item) => item.shift === 0)).toBe(true);
      await browserExpect(page.locator(`[data-sidebar-virtual-row="${sourceId}"]`)).toHaveCSS(
        'opacity',
        '0.65',
      );
      await moveDragPointer(page, {
        x: sidebarCenterX(geometry),
        y: geometry.viewport.bottom - SCROLL_BAND_INSET_PX,
      });
      await observeAnimationFrames(page, 36);
      expect((await readSidebar(page)).scrollTop).toBe(0);
      await page.mouse.up();
      await expectDragCleared(page);
      expect(capturedReorderRequests(fixture)).toEqual([]);
      expect(await normalOrder(integration)).toEqual(order);
    });
  }, 120_000);

  test('reorders within pinned and archived bands but never writes across bands', async () => {
    await withSidebarChromiumFixture('sidebar-band-reorder-isolation', async (fixture) => {
      const { page, integration } = fixture;
      const { order: created } = await openFlatChats(fixture, { count: 7 });
      for (const chatId of created.slice(0, 2)) await integration.client.togglePinned(chatId);
      for (const chatId of created.slice(5)) await integration.client.toggleArchive(chatId);
      const pinned = await serverBandOrder(integration, 'pinned');
      const archived = await serverBandOrder(integration, 'archived');
      const normal = await normalOrder(integration);
      const [pinnedSource, pinnedTarget] = pinned;
      const [archivedSource, archivedTarget] = archived;
      const [normalSource, normalTarget] = normal;
      if (
        !pinnedSource ||
        !pinnedTarget ||
        !archivedSource ||
        !archivedTarget ||
        !normalSource ||
        !normalTarget
      ) {
        throw new Error('Expected two peers in each reorderable band.');
      }
      await waitForSidebarOrder(page, pinned, 'pinned');
      await waitForSidebarOrder(page, archived, 'archived');
      await waitForSidebarOrder(page, normal);

      const sameBands = [
        {
          band: 'pinned' as const,
          sourceId: pinnedSource,
          targetId: pinnedTarget,
          expected: moveRelative(pinned, {
            sourceId: pinnedSource,
            targetId: pinnedTarget,
            position: 'after',
          }),
        },
        {
          band: 'archived' as const,
          sourceId: archivedSource,
          targetId: archivedTarget,
          expected: moveRelative(archived, {
            sourceId: archivedSource,
            targetId: archivedTarget,
            position: 'after',
          }),
        },
      ];
      for (const { band, sourceId, targetId, expected } of sameBands) {
        const drag = await beginDrag(page, sourceId);
        await previewTarget(page, drag, { targetId, position: 'after' });
        await dropDrag(fixture, sourceId, { band, order: expected });
      }
      const crossBands = [
        {
          sourceId: pinnedSource,
          sameTarget: pinnedTarget,
          samePosition: 'before' as const,
          outsideTarget: normalTarget,
        },
        {
          sourceId: normalSource,
          sameTarget: normalTarget,
          samePosition: 'after' as const,
          outsideTarget: archivedSource,
        },
      ];
      for (const { sourceId, sameTarget, samePosition, outsideTarget } of crossBands) {
        const drag = await beginDrag(page, sourceId);
        await previewTarget(page, drag, {
          targetId: sameTarget,
          position: samePosition,
        });
        await moveDragPointer(page, await rowPoint(page, outsideTarget, 0.8));
        await browserExpect(page.locator('[data-sidebar-drop-slot="target"]')).toHaveCount(0);
        await page.mouse.up();
        await expectDragCleared(page);
      }
      expect(capturedReorderRequests(fixture)).toEqual([
        relativeRequest(pinnedSource, {
          targetId: pinnedTarget,
          position: 'after',
        }),
        relativeRequest(archivedSource, {
          targetId: archivedTarget,
          position: 'after',
        }),
      ]);
      expect(await serverBandOrder(integration, 'pinned')).toEqual(sameBands[0]!.expected);
      expect(await serverBandOrder(integration, 'archived')).toEqual(sameBands[1]!.expected);
      expect(await normalOrder(integration)).toEqual(normal);
    });
  }, 120_000);

  test('reorders from a touch long press and keeps a held press as multi-select', async () => {
    await withSidebarChromiumFixture('sidebar-touch-reorder', async (fixture) => {
      const { integration } = fixture;
      const settings = NESTED_SETTINGS;
      const { a, b, a1, a2, b1 } = await createSidebarDelegationFixture(integration);
      const order = [b, b1, a, a1, a2];
      await withSidebarPage(
        fixture,
        {
          viewport: { width: 390, height: 844 },
          settings,
          isMobile: true,
          hasTouch: true,
        },
        async (touch, touchContext) => {
          await touch.goto(`${integration.garcon.baseUrl}/chat/${a}`);
          await touch.waitForSelector('.mobile-shell');
          await touch.getByRole('button', { name: 'Menu', exact: true }).click();
          await waitForSidebarOrder(touch, order);
          const cdp = await touchContext.newCDPSession(touch);
          const dispatchTouch = (
            type: 'touchStart' | 'touchMove' | 'touchEnd' | 'touchCancel',
            point?: SidebarPoint,
          ) =>
            cdp.send('Input.dispatchTouchEvent', {
              type,
              touchPoints: point ? [point] : [],
            });

          const heldOrigin = await rowPoint(touch, b, 0.5);
          expect(await touchPressActivated(touch)).toBe(false);
          await dispatchTouch('touchStart', heldOrigin);
          await waitForTouchActivation(touch);
          const held = await readSidebar(touch);
          expect(renderedChatIds(held)).toEqual(order);
          expect(held.slots).toEqual([]);
          expect(held.items.every((item) => item.shift === 0 && !item.lifted)).toBe(true);
          await dispatchTouch('touchEnd');
          await browserExpect(
            touch.locator(`[data-sidebar-virtual-row="${b}"] [role="checkbox"]`),
          ).toHaveAttribute('aria-checked', 'true');
          await browserExpect(touch.getByText(/^\d+ selected$/)).toHaveText('1 selected');
          expect(capturedReorderRequests(fixture)).toEqual([]);
          await touch.getByRole('button', { name: 'Done', exact: true }).click();
          await browserExpect(touch.getByText(/^\d+ selected$/)).toHaveCount(0);

          const from = await rowPoint(touch, a, 0.5);
          const to = await rowPoint(touch, b, 0.2);
          const grabOffset = from.y - chatItem(await readSidebar(touch), a).y;
          const liftedTopAt = (fingerY: number, geometry: SidebarGeometry) =>
            geometry.sizerTop +
            Math.min(
              Math.max(fingerY - geometry.sizerTop - grabOffset, 0),
              geometry.sizerHeight - chatItem(geometry, a).size,
            );
          const liftedPreview = {
            targetId: b,
            position: 'before' as const,
            lifted: true,
          };
          await dispatchTouch('touchStart', from);
          await waitForTouchActivation(touch);
          for (let step = 1; step <= 4; step += 1) {
            await dispatchTouch('touchMove', {
              x: to.x,
              y: from.y + ((to.y - from.y) * step) / 4,
            });
          }
          await expectPreview(touch, { sourceId: a }, liftedPreview);
          await dispatchTouch('touchCancel');
          await expectDragCleared(touch);
          await waitForSidebarOrder(touch, order);
          const cancelled = await readSidebar(touch);
          expect(cancelled.items.every((item) => !item.lifted)).toBe(true);
          expect(capturedReorderRequests(fixture)).toEqual([]);

          await dispatchTouch('touchStart', from);
          await waitForTouchActivation(touch);
          const pressed = await readSidebar(touch);
          expect(renderedChatIds(pressed)).toEqual(order);
          expect(pressed.slots).toEqual([]);
          let finger = from;
          for (let step = 1; step <= 8; step += 1) {
            finger = { x: to.x, y: from.y + ((to.y - from.y) * step) / 8 };
            await dispatchTouch('touchMove', finger);
            if (step === 4) {
              const midway = await readSidebar(touch);
              expect(chatItem(midway, a).y).toBeCloseTo(liftedTopAt(finger.y, midway), 0);
            }
          }
          const preview = await expectPreview(touch, { sourceId: a }, liftedPreview);
          expect(preview.slots[0]).toMatchObject({
            state: 'target',
            text: '+2',
          });
          expect(renderedChatIds(preview)).toEqual([b, b1, a]);
          expect(chatItem(preview, a).y).toBeCloseTo(liftedTopAt(finger.y, preview), 0);
          expect(chatItem(preview, a).opacity).toBeCloseTo(0.9, 2);

          const beyond = { x: to.x, y: preview.viewport.top - 60 };
          await dispatchTouch('touchMove', beyond);
          const clamped = await expectPreview(touch, { sourceId: a }, liftedPreview);
          expect(chatItem(clamped, a).y).toBeCloseTo(liftedTopAt(beyond.y, clamped), 0);
          expect(chatItem(clamped, a).y).toBeCloseTo(clamped.sizerTop, 0);
          expect(chatItem(clamped, a).opacity).toBeCloseTo(0.9, 2);
          await dispatchTouch('touchMove', to);
          await expectPreview(touch, { sourceId: a }, liftedPreview);
          expect(capturedReorderRequests(fixture)).toEqual([]);
          const [saved] = await Promise.all([
            touch.waitForResponse((response) => isReorderRequest(response.request())),
            dispatchTouch('touchEnd'),
          ]);
          expect(saved.ok()).toBe(true);
          await waitForSidebarOrder(touch, [a, a1, a2, b, b1]);
          await expectDragCleared(touch);
          expect(capturedReorderRequests(fixture)).toEqual([
            relativeRequest(a, { targetId: b, position: 'before' }),
          ]);
        },
      );
    });
  }, 120_000);

  test('auto-scrolls mobile touch drags to the bottom and stops cleanly on cancel', async () => {
    await withSidebarChromiumFixture('sidebar-touch-edge-scroll', async (fixture) => {
      const { integration } = fixture;
      await createChats(integration, 26);
      const order = await normalOrder(integration);
      const sourceId = order[0]!;
      const lastId = order.at(-1)!;
      await withSidebarPage(
        fixture,
        {
          viewport: { width: 390, height: 844 },
          settings: FLAT_SETTINGS,
          isMobile: true,
          hasTouch: true,
        },
        async (touch, touchContext) => {
          await touch.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
          await touch.waitForSelector('.mobile-shell');
          await touch.getByRole('button', { name: 'Menu', exact: true }).click();
          await touch.locator(CHAT_ROW_SELECTOR).first().waitFor();
          const cdp = await touchContext.newCDPSession(touch);
          const dispatchTouch = (
            type: 'touchStart' | 'touchMove' | 'touchEnd' | 'touchCancel',
            point?: SidebarPoint,
          ) =>
            cdp.send('Input.dispatchTouchEvent', {
              type,
              touchPoints: point ? [point] : [],
            });
          await recordSidebarScrolls(touch);

          const startCancelled = async (sourceId: string) => {
            const startedAt = await pageClock(touch);
            const from = await rowPoint(touch, sourceId, 0.5);
            await dispatchTouch('touchStart', from);
            await waitForTouchActivation(touch);
            const geometry = await readSidebar(touch);
            const band = scrollBandPoint(geometry, 'bottom');
            for (let step = 1; step <= 8; step += 1) {
              await dispatchTouch('touchMove', {
                x: from.x,
                y: from.y + ((band.y - from.y) * step) / 8,
              });
              if (step === 1) await observeAnimationFrames(touch, 1);
            }
            return startedAt;
          };
          const cancelledAt = await startCancelled(sourceId);
          const steps = await expectSteadyScroll(touch, {
            after: cancelledAt,
            minimumSamples: 3,
            past: 3 * SINGLE_LINE_ROW_HEIGHT,
            direction: 'down',
            timeout: 10_000,
          });
          expectMonotonicScroll(steps, 0, 'down');
          await dispatchTouch('touchCancel');
          await expectDragCleared(touch);
          const stoppedAt = await pageClock(touch);
          const stopped = (await readSidebar(touch)).scrollTop;
          await observeAnimationFrames(touch, 12);
          const afterCancel = await recordedScrolls(touch, stoppedAt);
          expect(afterCancel.at(-1)?.top ?? stopped).toBe(stopped);
          expect((await readSidebar(touch)).scrollTop).toBe(stopped);
          expect(capturedReorderRequests(fixture)).toEqual([]);

          const committedSourceId = order[4]!;
          await touch.locator(SIDEBAR_VIEWPORT).evaluate((element) => {
            element.scrollTop = 0;
          });
          await waitForSidebar(touch, (geometry) => {
            const source = geometry.items.find((item) => item.id === committedSourceId);
            return (
              geometry.scrollTop === 0 &&
              source !== undefined &&
              source.y >= geometry.viewport.top &&
              source.y + source.size <= geometry.viewport.bottom
            );
          });
          await recordSidebarScrolls(touch);
          const committedAt = await startCancelled(committedSourceId);
          await touch
            .locator(
              `[data-sidebar-virtual-row="${committedSourceId}"][data-sidebar-drag-mode="reorder"]`,
            )
            .waitFor();
          await expectSteadyScroll(touch, {
            after: committedAt,
            minimumSamples: 3,
            past: 6 * SINGLE_LINE_ROW_HEIGHT,
            direction: 'down',
            timeout: 10_000,
          });
          await expectPreview(
            touch,
            { sourceId: committedSourceId },
            { targetId: lastId, position: 'after', lifted: true },
          );
          expect(capturedReorderRequests(fixture)).toEqual([]);
          const [response] = await Promise.all([
            touch.waitForResponse((candidate) => isReorderRequest(candidate.request())),
            dispatchTouch('touchEnd'),
          ]);
          expect(response.ok()).toBe(true);
          await expectDragCleared(touch);
          expect(capturedReorderRequests(fixture)).toEqual([
            relativeRequest(committedSourceId, {
              targetId: lastId,
              position: 'after',
            }),
          ]);
          expect(await normalOrder(integration)).toEqual([
            ...order.filter((id) => id !== committedSourceId),
            committedSourceId,
          ]);
        },
      );
    });
  }, 120_000);

  test('updates the landing slot from one move onto a new row and from one move inside a row', async () => {
    await withSidebarChromiumFixture('sidebar-single-move-preview', async (fixture) => {
      const { page } = fixture;
      const { order } = await openFlatChats(fixture, { count: 6 });
      const sourceId = order[0]!,
        neighbourId = order[1]!,
        farId = order[2]!;
      const drag = await beginDrag(page, sourceId);
      const settles = await trackSingleMoveLatency(page);
      const expectedTop = (anchor: DropTarget) =>
        expectedAnchorSlotTop(drag.resting, sourceId, anchor);

      const moveTo = async (target: DropTarget, fraction: number) => {
        await settles(
          async () => moveDragPointer(page, await rowPoint(page, target.targetId, fraction)),
          expectedTop(target),
        );
        await expectPreview(page, { sourceId, resting: drag.resting }, target);
      };
      await moveTo({ targetId: farId, position: 'before' }, 0.2);
      await expectSlotTopMismatchIgnored(page);
      await moveTo({ targetId: farId, position: 'after' }, 0.8);
      await moveTo({ targetId: neighbourId, position: 'after' }, 0.8);
      const [third, fourth, fifth] = order.slice(3);
      if (!third || !fourth || !fifth) throw new Error('Expected six chats.');
      await dropDrag(fixture, sourceId, {
        order: [neighbourId, sourceId, farId, third, fourth, fifth],
      });
    });
  }, 120_000);

  test('activates peer previews and top-edge scrolling from direct first moves', async () => {
    await withSidebarChromiumFixture('sidebar-direct-first-moves', async (fixture) => {
      const { page, integration } = fixture;
      const { order } = await openFlatChats(fixture, {
        count: 6,
        viewport: { width: 1280, height: 520 },
        settings: { sidebarChatItemLayout: 'single-line' },
      });
      const sourceId = order[0]!,
        targetId = order[2]!;
      const sourcePoint = await rowPoint(page, sourceId, 0.5);
      const targetPoint = await rowPoint(page, targetId, 0.8);
      const beforeDrag = await readSidebar(page);
      const settles = await trackSingleMoveLatency(page);
      await page.mouse.move(sourcePoint.x, sourcePoint.y);
      await page.mouse.down();
      await settles(
        async () => page.mouse.move(targetPoint.x, targetPoint.y),
        expectedAnchorSlotTop(beforeDrag, sourceId, {
          targetId,
          position: 'after',
        }),
      );
      await expectPreview(page, { sourceId }, { targetId, position: 'after' });
      const reordered = moveRelative(order, {
        sourceId,
        targetId,
        position: 'after',
      });
      await dropDrag(fixture, sourceId, { order: reordered });
      expect(capturedReorderRequests(fixture)).toEqual([
        {
          chatId: sourceId,
          placement: {
            kind: 'relative',
            referenceChatId: targetId,
            position: 'after',
          },
        },
      ]);

      await createChats(integration, 20);
      const beforeDirectJump = await normalOrder(integration);
      await waitForSidebar(
        page,
        (geometry) => geometry.sizerHeight === beforeDirectJump.length * SINGLE_LINE_ROW_HEIGHT,
      );
      await page.locator(SIDEBAR_VIEWPORT).evaluate((element, top) => {
        element.scrollTop = top;
      }, 6 * SINGLE_LINE_ROW_HEIGHT);
      const scrolled = await waitForSidebar(
        page,
        (geometry) => geometry.scrollTop === 6 * SINGLE_LINE_ROW_HEIGHT,
      );
      const edgeSource = scrolled.items.find(
        (item) =>
          item.id !== null &&
          item.y >= scrolled.viewport.top + 3 * SINGLE_LINE_ROW_HEIGHT &&
          item.y + item.size <= scrolled.viewport.bottom,
      );
      if (!edgeSource?.id) throw new Error('Expected a source below the top edge.');
      await recordSidebarScrolls(page);
      const jumpedAt = await pageClock(page);
      await page.mouse.move(sidebarCenterX(scrolled), edgeSource.y + edgeSource.size / 2);
      await page.mouse.down();
      await page.mouse.move(sidebarCenterX(scrolled), scrolled.viewport.top + 20);
      const steps = await expectSteadyScroll(page, {
        after: jumpedAt,
        minimumSamples: 2,
        past: scrolled.scrollTop - SINGLE_LINE_ROW_HEIGHT,
        direction: 'up',
        timeout: 2_000,
      });
      expect(steps.at(-1)!.top).toBeLessThan(scrolled.scrollTop);
      expectMonotonicScroll(steps, scrolled.scrollTop, 'up');
      await cancelDragWithEscape(page);
      expect(capturedReorderRequests(fixture)).toHaveLength(1);
      expect(await normalOrder(integration)).toEqual(beforeDirectJump);
    });
  }, 120_000);

  test('holds the scroll offset at the bottom edge and steps smoothly at the top edge while a bottom branch folds', async () => {
    await withSidebarChromiumFixture('sidebar-fold-edge-scroll', async (fixture) => {
      const { page } = fixture;
      const { a, a1, a2, b, b1, resting } = await openDelegatedBranches(fixture, {
        extraChats: 12,
        viewport: { width: 1280, height: 520 },
        scrollToBottom: true,
      });
      const viewportHeight = resting.viewport.bottom - resting.viewport.top;
      expect(renderedChatIds(resting).slice(-5)).toEqual([b, b1, a, a1, a2]);
      await recordSidebarScrolls(page);

      await beginDrag(page, a);
      const folded = await readSidebar(page);
      const foldedHeight = 2 * SINGLE_LINE_ROW_HEIGHT;
      expect(folded.sizerHeight).toBe(resting.sizerHeight - foldedHeight);
      expect(folded.scrollTop).toBe(resting.scrollTop);
      expect(folded.listHeight).toBe(resting.listHeight);
      expect(folded.scrollTop + viewportHeight - folded.sizerHeight - LIST_BOTTOM_PADDING_PX).toBe(
        foldedHeight,
      );

      const bottomBandAt = await pageClock(page);
      await moveDragPointer(page, {
        x: sidebarCenterX(folded),
        y: folded.viewport.bottom - SCROLL_BAND_INSET_PX,
      });
      await expectPreview(page, { sourceId: a });
      await observeAnimationFrames(page, 30);
      expect((await readSidebar(page)).scrollTop).toBe(resting.scrollTop);
      for (const sample of await recordedScrolls(page, bottomBandAt)) {
        expect(sample.top).toBeGreaterThanOrEqual(resting.scrollTop - 0.5);
      }

      const topBandAt = await pageClock(page);
      await moveDragPointer(page, {
        x: sidebarCenterX(folded),
        y: folded.viewport.top + SCROLL_BAND_INSET_PX,
      });
      const steps = await expectSteadyScroll(page, {
        after: topBandAt,
        minimumSamples: 5,
        past: 0,
        direction: 'up',
        timeout: 10_000,
      });
      expect(steps.at(-1)!.top).toBe(0);
      expectMonotonicScroll(steps, resting.scrollTop, 'up');
      await cancelDragWithEscape(page);
      const restored = await readSidebar(page);
      expect(restored.sizerHeight).toBe(resting.sizerHeight);
      expect(restored.listHeight).toBe(resting.listHeight);
      expect(capturedReorderRequests(fixture)).toEqual([]);
    });
  }, 120_000);

  test('keeps the list anchored under a still pointer when a chat arrives above the viewport', async () => {
    await withSidebarChromiumFixture('sidebar-reorder-anchored-insertion', async (fixture) => {
      const { page, integration } = fixture;
      const { order, openId: sourceId } = await openFlatChats(fixture, {
        count: 26,
        viewport: { width: 1280, height: 520 },
        openIndex: 8,
        waitForAll: false,
      });
      const targetId = order[10]!;
      await page.locator(SIDEBAR_VIEWPORT).evaluate((element) => {
        element.scrollTop = 200;
      });
      await waitForSidebar(page, (geometry) => geometry.scrollTop === 200);
      const drag = await beginDrag(page, sourceId);
      const before = await previewTarget(page, drag, {
        targetId,
        position: 'after',
      });
      const slotScreenTop = before.sizerTop + before.slots[0]!.top;

      const [arrivedId] = await createChats(integration, 1);
      if (!arrivedId) throw new Error('Expected the arriving chat.');
      await expectAnchoredArrival(page, before);
      const after = await expectPreview(page, { sourceId }, { targetId, position: 'after' });
      expect(after.sizerTop + after.slots[0]!.top).toBeCloseTo(slotScreenTop, 0);
      await dropDrag(fixture, sourceId, {
        server: [arrivedId, ...moveRelative(order, { sourceId, targetId, position: 'after' })],
      });
    });
  }, 120_000);

  test('keeps a bottom-folded target anchored when a chat arrives above the viewport', async () => {
    await withSidebarChromiumFixture('sidebar-folded-anchored-insertion', async (fixture) => {
      const { page, integration } = fixture;
      const { a, a1, a2, b, b1, resting } = await openDelegatedBranches(fixture, {
        extraChats: 12,
        viewport: { width: 1280, height: 520 },
        settings: { sidebarChatItemLayout: 'single-line' },
        scrollToBottom: true,
      });
      expect(renderedChatIds(resting).slice(-5)).toEqual([b, b1, a, a1, a2]);
      const beforeArrival = await normalOrder(integration);
      const drag = await beginDrag(page, a);
      const folded = await readSidebar(page);
      const foldedHeight = 2 * SINGLE_LINE_ROW_HEIGHT;
      const foldCompensation = folded.listHeight - folded.sizerHeight - LIST_BOTTOM_PADDING_PX;
      expect(folded.sizerHeight).toBe(resting.sizerHeight - foldedHeight);
      expect(folded.scrollTop).toBe(resting.scrollTop);
      expect(foldCompensation).toBe(foldedHeight);
      expect(foldCompensation).toBeGreaterThan(0);
      const before = await previewTarget(page, drag, {
        targetId: b,
        position: 'before',
      });
      const targetScreenY = chatItem(before, b).y;
      const slotScreenTop = before.sizerTop + before.slots[0]!.top;

      const [arrivedId] = await createChats(integration, 1);
      if (!arrivedId) throw new Error('Expected the arriving chat.');
      const anchored = await expectAnchoredArrival(page, before);
      expect(anchored.listHeight - anchored.sizerHeight - LIST_BOTTOM_PADDING_PX).toBe(
        foldedHeight,
      );
      const after = await expectPreview(page, { sourceId: a }, { targetId: b, position: 'before' });
      expect(chatItem(after, b).y).toBeCloseTo(targetScreenY, 0);
      expect(after.sizerTop + after.slots[0]!.top).toBeCloseTo(slotScreenTop, 0);
      await dropDrag(fixture, a, {
        server: [
          arrivedId,
          ...moveRelative(beforeArrival, {
            sourceId: a,
            targetId: b,
            position: 'before',
          }),
        ],
      });
      expect(capturedReorderRequests(fixture)).toEqual([
        {
          chatId: a,
          placement: {
            kind: 'relative',
            referenceChatId: b,
            position: 'before',
          },
        },
      ]);
    });
  }, 120_000);

  test('starts edge scrolling as soon as a drag waiting for an earlier save re-arms', async () => {
    await withSidebarChromiumFixture('sidebar-reorder-busy-rearm-scroll', async (fixture) => {
      const { page, integration } = fixture;
      await page.setViewportSize({ width: 1280, height: 520 });
      await page.addInitScript(seedLocalSettings, FLAT_SETTINGS);
      await createChats(integration, 26);
      const order = await normalOrder(integration);
      const [firstId, secondId, sourceId, lastId] = [order[0], order[1], order[5], order.at(-1)];
      if (!firstId || !secondId || !sourceId || !lastId) {
        throw new Error('Expected a long chat list.');
      }
      await page.goto(`${integration.garcon.baseUrl}/chat/${firstId}`);
      await page.locator(CHAT_ROW_SELECTOR).first().waitFor();
      await withFirstMoveSaving(
        fixture,
        { sourceId: firstId, targetId: secondId, position: 'after' },
        async (releaseFirstSave) => {
          await recordSidebarScrolls(page);
          const idleAt = await pageClock(page);
          const waiting = await expectWorkspaceOnlyDrag(page, sourceId);
          await moveDragPointer(page, {
            x: sidebarCenterX(waiting.resting),
            y: waiting.resting.viewport.bottom - SCROLL_BAND_INSET_PX,
          });
          await observeAnimationFrames(page, 24);
          const idle = await readSidebar(page);
          expect(idle.dragModes).toEqual([{ id: sourceId, mode: 'workspace' }]);
          expect(idle.scrollTop).toBe(0);
          expect(await recordedScrolls(page, idleAt)).toEqual([]);

          const releasedAt = await pageClock(page);
          expect((await releaseFirstSave()).ok()).toBe(true);
          await page
            .locator(`[data-sidebar-virtual-row="${sourceId}"][data-sidebar-drag-mode="reorder"]`)
            .waitFor();
          const steps = await expectSteadyScroll(page, {
            after: releasedAt,
            minimumSamples: 2,
            past: 12 * SINGLE_LINE_ROW_HEIGHT,
            direction: 'down',
            timeout: 10_000,
          });
          expectMonotonicScroll(steps, 0, 'down');
          const scrolled = await readSidebar(page);
          expect(scrolled.scrollTop).toBeGreaterThan(12 * SINGLE_LINE_ROW_HEIGHT);
          expect(scrolled.dragModes).toEqual([{ id: sourceId, mode: 'reorder' }]);
          await expectPreview(page, { sourceId }, { targetId: lastId, position: 'after' });
          await dropDrag(fixture, sourceId, {
            server: [
              secondId,
              firstId,
              ...order.slice(2).filter((id) => id !== sourceId),
              sourceId,
            ],
          });
          expect(capturedReorderRequests(fixture)).toEqual([
            {
              chatId: firstId,
              placement: {
                kind: 'relative',
                referenceChatId: secondId,
                position: 'after',
              },
            },
            {
              chatId: sourceId,
              placement: {
                kind: 'relative',
                referenceChatId: lastId,
                position: 'after',
              },
            },
          ]);
        },
      );
    });
  }, 120_000);

  test('aligns delegated child landing slots in detailed and compact layouts', async () => {
    await withSidebarChromiumFixture('sidebar-delegated-child-slot-inset', async (fixture) => {
      const { integration } = fixture;
      const { a, a1, a2, b, b1 } = await createSidebarDelegationFixture(integration);
      for (const [layout, rowHeight] of [
        ['detailed', DETAILED_ROW_HEIGHT],
        ['compact', COMPACT_ROW_HEIGHT],
      ] as const) {
        await withSidebarPage(
          fixture,
          {
            viewport: { width: 1440, height: 900 },
            settings: {
              ...NESTED_SETTINGS,
              sidebarChatItemLayout: layout,
              sidebarGroupingFields: [{ field: 'project', enabled: true }],
            },
          },
          async (page) => {
            await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
            await waitForSidebarOrder(page, [b, b1, a, a1, a2]);
            await page.evaluate(() => document.fonts.ready);
            const resting = await readSidebar(page);
            const child = chatItem(resting, a1);
            expect(child.size).toBe(rowHeight);
            expect(child.depth).toBe(1);
            expect(child.contentInset).toBe(SIDEBAR_INSET_STEP_PX);

            const drag = await beginDrag(page, a1);
            const origin = await readSidebar(page);
            expect(origin.slots[0]).toMatchObject({
              state: 'origin',
              inset: child.contentInset,
            });
            const preview = await previewTarget(page, drag, {
              targetId: a2,
              position: 'after',
            });
            expect(preview.slots[0]).toMatchObject({
              state: 'target',
              inset: chatItem(preview, a1).contentInset,
            });
            expect(preview.slots[0]!.inset).not.toBe(2 * SIDEBAR_INSET_STEP_PX);
            await cancelDragWithEscape(page);
          },
        );
      }
    });
  }, 120_000);

  test('removes the displacement transition when sidebar motion is reduced', async () => {
    await withSidebarChromiumFixture('sidebar-drag-reduce-motion', async (fixture) => {
      const { page, integration } = fixture;
      const settings = FLAT_SETTINGS;
      await page.addInitScript(seedLocalSettings, settings);
      await createChats(integration, 8);
      const order = await normalOrder(integration);
      const sourceId = order[0]!;
      const targetId = order[3]!;
      if (!sourceId || !targetId) throw new Error('Expected eight chats.');
      await page.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
      await waitForSidebarOrder(page, order);
      const animated = await beginDrag(page, sourceId);
      await previewTarget(page, animated, { targetId, position: 'after' });
      const defaultTransitions = await readDragTransitions(page);
      expect(defaultTransitions.animated).toBeGreaterThan(0);
      expect(defaultTransitions.durations).toEqual(['0.15s']);
      await cancelDragWithEscape(page);

      await withSidebarPage(
        fixture,
        {
          viewport: { width: 1440, height: 900 },
          settings: { ...settings, reduceMotion: true },
        },
        async (reduced) => {
          await reduced.goto(`${integration.garcon.baseUrl}/chat/${sourceId}`);
          await waitForSidebarOrder(reduced, order);
          const drag = await beginDrag(reduced, sourceId);
          await moveDragPointer(reduced, await rowPoint(reduced, targetId, 0.8));
          await reduced.locator('[data-sidebar-drop-slot="target"]').waitFor();
          const immediate = await readDragTransitions(reduced);
          expect(immediate.animated).toBeGreaterThan(0);
          expect(immediate.durations).toEqual(['0s']);
          const settled = await readSidebar(reduced);
          for (const item of settled.items) {
            expect(item.y).toBeCloseTo(settled.sizerTop + item.top + item.shift, 0);
          }
          await expectPreview(
            reduced,
            { sourceId, resting: drag.resting },
            { targetId, position: 'after' },
          );
        },
      );
    });
  }, 120_000);
});
