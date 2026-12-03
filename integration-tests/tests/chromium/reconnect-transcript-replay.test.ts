import { describe, expect, test } from 'bun:test';
import { join } from 'node:path';
import type { BrowserContext, Page } from 'playwright';
import { AssistantMessage } from '../../../common/chat-types.js';
import type { LedgerRowDraft } from '../../../server/legacy/server/controller/ledger/contracts.js';
import { TranscriptLedgerStore } from '../../../server/legacy/server/controller/ledger/store.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import {
  type ChromiumFixture,
  withChromiumFixture,
} from '../../support/chromium-fixture.js';

const FEED_SELECTOR = '[data-chat-scroll-viewport]';
const MESSAGE_SELECTOR = '[data-chat-message-type]';
const SIZER_SELECTOR = '[data-chat-virtual-sizer]';
const ITEM_SELECTOR = '[data-chat-virtual-item]';
const EXPECTED_RECONNECT_BROWSER_ERRORS = [
  /^console\.error: WebSocket connection to 'ws:\/\/127\.0\.0\.1:\d+\/ws\?v=\d+' failed: Error in connection establishment: net::ERR_CONNECTION_REFUSED$/,
  /^console\.error: WebSocket error: \{readyState: 3, visibilityState: visible, online: true\}$/,
  /^console\.error: Failed to load resource: net::ERR_CONNECTION_REFUSED$/,
];

interface ReplayGate {
  armed: boolean;
  events: unknown[];
  forcedStaleView: boolean;
  held: boolean;
  heldSocket: WebSocket | null;
  matchingRequests: Record<string, unknown>[];
  mode: 'force-stale-first' | 'hold-continuation' | null;
  openCount: number;
  release: (() => void) | null;
  targetChatId: string | null;
}

interface DetachedReplayAnchor {
  key: string;
  offset: number;
  rowId: string;
  text: string;
}

interface DetachedReplayFrame {
  connected: boolean;
  offset: number | null;
  rowId: string | null;
  sameExecutor: boolean;
  text: string | null;
}

interface DetachedReplaySampler {
  active: boolean;
  done: boolean;
  frames: DetachedReplayFrame[];
}

interface HeldTranscriptSnapshot {
  readonly received: Promise<void>;
  release(): void;
}

type ReplayGateScope = typeof globalThis & {
  __garconDetachedReplaySampler?: DetachedReplaySampler;
  __garconReplayGate?: ReplayGate;
};

async function installReplayGate(context: BrowserContext): Promise<void> {
  await context.addInitScript(seedLocalSettings, { combineToolUseMessages: false });
  await context.addInitScript(() => {
    const scope = globalThis as ReplayGateScope;
    const gate: ReplayGate = {
      armed: false,
      events: [],
      forcedStaleView: false,
      held: false,
      heldSocket: null,
      matchingRequests: [],
      mode: null,
      openCount: 0,
      release: null,
      targetChatId: null,
    };
    scope.__garconReplayGate = gate;
    const NativeWebSocket = globalThis.WebSocket;
    globalThis.WebSocket = new Proxy(NativeWebSocket, {
      construct(Target, args: ConstructorParameters<typeof WebSocket>) {
        const socket = new Target(...args);
        const url = new URL(String(args[0]), globalThis.location.href);
        if (url.pathname !== '/ws') return socket;
        const send = socket.send.bind(socket);
        socket.addEventListener('open', () => {
          gate.openCount += 1;
        });
        socket.addEventListener('message', (event) => {
          try {
            gate.events.push(JSON.parse(String(event.data)));
          } catch {
            // Product code owns malformed-message handling.
          }
        });
        socket.send = (data) => {
          let request: Record<string, unknown> | null = null;
          if (typeof data === 'string') {
            try {
              const parsed = JSON.parse(data);
              request = parsed && typeof parsed === 'object' && !Array.isArray(parsed)
                ? parsed as Record<string, unknown>
                : null;
            } catch {
              request = null;
            }
          }
          if (
            gate.armed
            && request?.type === 'chat-subscribe'
            && request.chatId === gate.targetChatId
          ) {
            gate.matchingRequests.push(request);
            if (gate.mode === 'force-stale-first' && gate.matchingRequests.length === 1) {
              gate.forcedStaleView = true;
              send(JSON.stringify({
                ...request,
                transcriptViewId: `${String(request.transcriptViewId)}:forced-stale`,
              }));
              return;
            }
            if (gate.mode === 'hold-continuation' && gate.matchingRequests.length === 2) {
              gate.held = true;
              gate.heldSocket = socket;
              gate.release = () => {
                gate.release = null;
                send(data);
              };
              return;
            }
          }
          send(data);
        };
        return socket;
      },
    });
  });
}

async function replayGateOpenCount(page: Page): Promise<number> {
  return page.evaluate(() => (globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0);
}

async function armReplayGate(
  page: Page,
  options: {
    chatId: string;
    mode: 'force-stale-first' | 'hold-continuation';
  },
): Promise<void> {
  await page.evaluate(({ chatId, mode }) => {
    const gate = (globalThis as ReplayGateScope).__garconReplayGate;
    if (!gate) throw new Error('Reconnect replay gate is unavailable.');
    gate.armed = true;
    gate.events = [];
    gate.forcedStaleView = false;
    gate.held = false;
    gate.heldSocket = null;
    gate.matchingRequests = [];
    gate.mode = mode;
    gate.release = null;
    gate.targetChatId = chatId;
  }, options);
}

async function waitForReplayGate(
  page: Page,
  previousConnections: number,
  predicate: 'forcedStaleView' | 'held',
): Promise<void> {
  await page.waitForFunction(
    (previous) => ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > previous,
    previousConnections,
  );
  try {
    await page.waitForFunction(
      (field) => (globalThis as ReplayGateScope).__garconReplayGate?.[field] === true,
      predicate,
    );
  } catch (error) {
    const diagnostic = await page.evaluate(() => {
      const gate = (globalThis as ReplayGateScope).__garconReplayGate;
      return gate
        ? {
            forcedStaleView: gate.forcedStaleView,
            held: gate.held,
            matchingRequests: gate.matchingRequests,
            mode: gate.mode,
            openCount: gate.openCount,
            targetChatId: gate.targetChatId,
          }
        : null;
    });
    throw new Error(
      `Reconnect replay gate did not reach ${predicate}: ${JSON.stringify(diagnostic)}`,
      { cause: error },
    );
  }
}

async function waitForHeldContinuation(page: Page, previousConnections: number): Promise<void> {
  await waitForReplayGate(page, previousConnections, 'held');
}

async function waitForForcedStaleView(page: Page, previousConnections: number): Promise<void> {
  await waitForReplayGate(page, previousConnections, 'forcedStaleView');
}

async function waitForLiveEvent(page: Page, content: string): Promise<void> {
  await page.waitForFunction(
    (expected) => ((globalThis as ReplayGateScope).__garconReplayGate?.events ?? []).some(
      (event) => (
        event !== null
        && typeof event === 'object'
        && !Array.isArray(event)
        && (event as Record<string, unknown>).type === 'chat-messages'
        && JSON.stringify(event).includes(expected)
      ),
    ),
    content,
  );
}

async function releaseHeldContinuation(page: Page): Promise<void> {
  await page.evaluate(() => {
    const release = (globalThis as ReplayGateScope).__garconReplayGate?.release;
    if (!release) throw new Error('No held reconnect continuation is available.');
    release();
  });
}

async function closeHeldContinuationSocket(page: Page): Promise<void> {
  await page.evaluate(() => {
    const gate = (globalThis as ReplayGateScope).__garconReplayGate;
    if (!gate?.heldSocket) throw new Error('No held replay socket is available.');
    gate.heldSocket.close();
    gate.heldSocket = null;
    gate.release = null;
  });
}

async function holdNextNewestTranscriptSnapshot(
  page: Page,
  chatId: string,
): Promise<HeldTranscriptSnapshot> {
  let markReceived: () => void = () => {};
  let releaseResponse: () => void = () => {};
  const received = new Promise<void>((resolve) => {
    markReceived = resolve;
  });
  const released = new Promise<void>((resolve) => {
    releaseResponse = resolve;
  });
  let held = false;
  await page.route('**/api/v1/chats/messages?**', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const isTargetSnapshot = !held
      && request.method() === 'GET'
      && url.searchParams.get('chatId') === chatId
      && !url.searchParams.has('beforeOrdinal');
    if (!isTargetSnapshot) {
      await route.continue();
      return;
    }

    held = true;
    const response = await route.fetch();
    markReceived();
    await released;
    await route.fulfill({ response });
  });
  return { received, release: releaseResponse };
}

function replayRows(count: number, finalContent: string): LedgerRowDraft[] {
  return Array.from({ length: count }, (_, index) => {
    const at = new Date(Date.UTC(2026, 7, 15, 12, 0, 0, index)).toISOString();
    return {
      kind: 'provider-row',
      at,
      message: new AssistantMessage(
        at,
        index === count - 1 ? finalContent : `reconnect-replay-${index + 1}`,
      ),
      providerMeta: null,
    };
  });
}

function appendLedgerRows(
  workspace: string,
  chatId: string,
  rows: readonly LedgerRowDraft[],
): void {
  const store = new TranscriptLedgerStore(join(workspace, 'transcript-ledgers'));
  try {
    const view = store.currentView(chatId);
    if (!view) throw new Error('Reconnect fixture lost its transcript view.');
    store.append(chatId, view.viewId, rows);
  } finally {
    store.close();
  }
}

async function createLongDirectTranscript(
  fixture: ChromiumFixture,
  promptPrefix: string,
): Promise<string> {
  const chatId = fixture.integration.newChatId();
  const initial = await fixture.integration.client.startDirectChat({
    chatId,
    content: `${promptPrefix}-0`,
    projectPath: fixture.integration.dirs.project,
    agent: fixture.integration.directAgents.openAi,
  });
  await fixture.integration.client.waitForTurnTerminal(chatId, initial.turnId);
  for (let index = 1; index < 75; index += 1) {
    const turn = await fixture.integration.client.runDirectChat({
      chatId,
      content: `${promptPrefix}-${index}`,
      agent: fixture.integration.directAgents.openAi,
    });
    await fixture.integration.client.waitForTurnTerminal(chatId, turn.turnId);
  }
  return chatId;
}

function assertNoUnexpectedReconnectBrowserErrors(errors: string[]): void {
  expect(errors.splice(0).filter((error) => (
    !EXPECTED_RECONNECT_BROWSER_ERRORS.some((pattern) => pattern.test(error))
  ))).toEqual([]);
}

// Keyboard paging starts a native smooth scroll that the later programmatic jump does not
// cancel, so a reading anchor captured before it ends moves by the remaining distance.
async function waitForSettledReadingPosition(page: Page): Promise<void> {
  await page.locator(FEED_SELECTOR).evaluate(async (feedElement, { itemSelector, sizerSelector }) => {
    const feed = feedElement as HTMLElement;
    const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    const readingPosition = () => {
      const viewport = feed.getBoundingClientRect();
      const anchor = [...feed.querySelectorAll<HTMLElement>(itemSelector)].find((candidate) => {
        const rect = candidate.getBoundingClientRect();
        return rect.bottom > viewport.top + 1
          && rect.top < viewport.bottom - 1
          && candidate.querySelector('[data-chat-row-id]');
      });
      return JSON.stringify([
        feed.scrollTop,
        document.querySelector<HTMLElement>(sizerSelector)?.dataset.chatVirtualModelCount ?? null,
        anchor?.dataset.chatVirtualItem ?? null,
        anchor ? anchor.getBoundingClientRect().top - viewport.top : null,
      ]);
    };
    let previous = '';
    let stableFrames = 0;
    for (let attempt = 0; attempt < 240; attempt += 1) {
      await frame();
      const current = readingPosition();
      const idle = feed.getAttribute('aria-busy') === 'false';
      stableFrames = idle && current === previous ? stableFrames + 1 : 0;
      previous = current;
      if (stableFrames >= 12) return;
    }
    throw new Error('The detached reading position did not settle.');
  }, { itemSelector: ITEM_SELECTOR, sizerSelector: SIZER_SELECTOR });
}

async function revealEarlierRows(page: Page): Promise<{
  expandedModelCount: number;
  initialModelCount: number;
}> {
  await page.locator(`${FEED_SELECTOR}[aria-busy="false"]`).waitFor();
  const initialModelCount = await page.locator(SIZER_SELECTOR).evaluate(async (sizerElement) => {
    const sizer = sizerElement as HTMLElement;
    const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    let previous = -1;
    let stableFrames = 0;
    for (let attempt = 0; attempt < 90; attempt += 1) {
      await frame();
      const current = Number(sizer.dataset.chatVirtualModelCount ?? 0);
      stableFrames = current > 0 && current === previous ? stableFrames + 1 : 0;
      previous = current;
      if (stableFrames >= 12) return current;
    }
    throw new Error('The bounded reconnect transcript did not settle.');
  });
  await page.locator(FEED_SELECTOR).focus();
  for (let press = 0; press < 32; press += 1) {
    const modelCount = await page.locator(SIZER_SELECTOR).evaluate(
      (sizer) => Number((sizer as HTMLElement).dataset.chatVirtualModelCount ?? 0),
    );
    if (modelCount > initialModelCount) break;
    await page.keyboard.press('PageUp');
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
  }
  await page.waitForFunction(
    ({ selector, previous }) =>
      Number(document.querySelector<HTMLElement>(selector)?.dataset.chatVirtualModelCount ?? 0)
        > previous,
    { selector: SIZER_SELECTOR, previous: initialModelCount },
  );
  await page.locator(`${FEED_SELECTOR}[aria-busy="false"]`).waitFor();
  await page.locator(FEED_SELECTOR).evaluate(async (feedElement) => {
    const feed = feedElement as HTMLElement;
    const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    feed.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1 }));
    feed.scrollTop = Math.max(1, (feed.scrollHeight - feed.clientHeight) / 2);
    feed.dispatchEvent(new Event('scroll', { bubbles: true }));
    for (let index = 0; index < 6; index += 1) await frame();
  });
  await page.waitForFunction(
    (selector) =>
      document.querySelector<HTMLElement>(selector)?.dataset.chatPinnedToBottom === 'false',
    FEED_SELECTOR,
  );
  await waitForSettledReadingPosition(page);
  const expandedModelCount = await page.locator(SIZER_SELECTOR).evaluate(
    (sizer) => Number((sizer as HTMLElement).dataset.chatVirtualModelCount ?? 0),
  );
  return { expandedModelCount, initialModelCount };
}

async function positionAtLoadedStart(page: Page): Promise<number> {
  await page.locator(FEED_SELECTOR).evaluate(async (feedElement) => {
    const feed = feedElement as HTMLElement;
    const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    feed.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1 }));
    feed.scrollTop = 1;
    feed.dispatchEvent(new Event('scroll', { bubbles: true }));
    for (let index = 0; index < 6; index += 1) await frame();
  });
  return page.locator(SIZER_SELECTOR).evaluate(async (sizerElement, feedSelector) => {
    const sizer = sizerElement as HTMLElement;
    const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    let previous = -1;
    let stableFrames = 0;
    for (let attempt = 0; attempt < 120; attempt += 1) {
      await frame();
      const feed = document.querySelector<HTMLElement>(feedSelector);
      const current = Number(sizer.dataset.chatVirtualModelCount ?? 0);
      const idle = feed?.getAttribute('aria-busy') === 'false';
      stableFrames = idle && current > 0 && current === previous ? stableFrames + 1 : 0;
      previous = current;
      if (stableFrames >= 12) return current;
    }
    throw new Error('The loaded-start paging sequence did not settle.');
  }, FEED_SELECTOR);
}

async function captureDetachedAnchor(page: Page): Promise<DetachedReplayAnchor> {
  return page.locator(FEED_SELECTOR).evaluate((feedElement, itemSelector) => {
    const feed = feedElement as HTMLElement;
    const viewport = feed.getBoundingClientRect();
    const wrapper = [...feed.querySelectorAll<HTMLElement>(itemSelector)].find((candidate) => {
      const rect = candidate.getBoundingClientRect();
      return rect.bottom > viewport.top + 1
        && rect.top < viewport.bottom - 1
        && candidate.querySelector('[data-chat-row-id]');
    });
    const row = wrapper?.querySelector<HTMLElement>('[data-chat-row-id]');
    const key = wrapper?.dataset.chatVirtualItem;
    const rowId = row?.dataset.chatRowId;
    if (!wrapper || !row || !key || !rowId) {
      throw new Error('No detached reconnect reading anchor is mounted.');
    }
    return {
      key,
      offset: wrapper.getBoundingClientRect().top - viewport.top,
      rowId,
      text: row.textContent ?? '',
    };
  }, ITEM_SELECTOR);
}

async function startDetachedReplaySampler(page: Page, anchor: DetachedReplayAnchor): Promise<void> {
  await page.evaluate(({ feedSelector, itemSelector, target }) => {
    const scope = globalThis as ReplayGateScope;
    const feed = document.querySelector<HTMLElement>(feedSelector);
    const original = [...document.querySelectorAll<HTMLElement>(itemSelector)].find(
      (item) => item.dataset.chatVirtualItem === target.key,
    );
    if (!feed || !original) throw new Error('Detached replay sampler could not resolve its anchor.');
    const sampler: DetachedReplaySampler = { active: true, done: false, frames: [] };
    scope.__garconDetachedReplaySampler = sampler;
    const sample = () => {
      if (!sampler.active) {
        sampler.done = true;
        return;
      }
      const current = [...document.querySelectorAll<HTMLElement>(itemSelector)].find(
        (item) => item.dataset.chatVirtualItem === target.key,
      );
      const row = current?.querySelector<HTMLElement>('[data-chat-row-id]');
      sampler.frames.push({
        connected: current?.isConnected === true,
        offset: current ? current.getBoundingClientRect().top - feed.getBoundingClientRect().top : null,
        rowId: row?.dataset.chatRowId ?? null,
        sameExecutor: current === original,
        text: row?.textContent ?? null,
      });
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, { feedSelector: FEED_SELECTOR, itemSelector: ITEM_SELECTOR, target: anchor });
}

async function finishDetachedReplaySampler(page: Page): Promise<DetachedReplayFrame[]> {
  await page.evaluate(() => {
    const sampler = (globalThis as ReplayGateScope).__garconDetachedReplaySampler;
    if (!sampler) throw new Error('Detached replay sampler is unavailable.');
    sampler.active = false;
  });
  await page.waitForFunction(
    () => (globalThis as ReplayGateScope).__garconDetachedReplaySampler?.done === true,
  );
  return page.evaluate(
    () => (globalThis as ReplayGateScope).__garconDetachedReplaySampler?.frames ?? [],
  );
}

function expectStableDetachedFrames(
  frames: readonly DetachedReplayFrame[],
  anchor: DetachedReplayAnchor,
): void {
  const diagnostic = JSON.stringify({ anchor, frames }, null, 2);
  expect(frames.length, diagnostic).toBeGreaterThan(2);
  expect(frames.filter((frame) => (
    !frame.connected
    || !frame.sameExecutor
    || frame.offset === null
    || frame.rowId !== anchor.rowId
    || frame.text !== anchor.text
  )), diagnostic).toEqual([]);
  expect(Math.max(...frames.map((frame) => (
    frame.offset === null
      ? Number.POSITIVE_INFINITY
      : Math.abs(frame.offset - anchor.offset)
  ))), diagnostic).toBeLessThanOrEqual(1);
}

describe('Chromium reconnect transcript replay', () => {
  test('[TLV5-REPLAY.05-CHROMIUM-01] finishes a fixed replay before applying live rows without a snapshot fallback', async () => {
    await withChromiumFixture('reconnect-live-replay-order', async (fixture, markPhase) => {
      await installReplayGate(fixture.context);

      markPhase('creating the initial transcript');
      const chatId = fixture.integration.newChatId();
      const initial = await fixture.integration.client.startDirectChat({
        chatId,
        content: 'reconnect-initial',
        projectPath: fixture.integration.dirs.project,
        agent: fixture.integration.directAgents.openAi,
      });
      await fixture.integration.client.waitForTurnTerminal(chatId, initial.turnId);

      markPhase('opening the selected transcript');
      await fixture.page.goto(
        `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`,
      );
      await fixture.page.locator(FEED_SELECTOR).waitFor();
      await fixture.page.waitForFunction(
        () => ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > 0,
      );
      await fixture.page.waitForFunction(
        (content) => document.body.textContent?.includes(content) === true,
        'echo:reconnect-initial',
      );

      const transcriptReads: string[] = [];
      fixture.page.on('request', (request) => {
        const url = new URL(request.url());
        if (/\/chats\/(?:combined-)?messages$/.test(url.pathname)) transcriptReads.push(url.toString());
      });
      const connectionCount = await replayGateOpenCount(fixture.page);
      await armReplayGate(fixture.page, { chatId, mode: 'hold-continuation' });

      const replayMarker = 'reconnect-replay-marker-450';
      markPhase('restarting with a multi-page missed range');
      await fixture.integration.crashAndRestartGarcon({
        reusePort: true,
        beforeStart: async () => {
          appendLedgerRows(
            fixture.integration.dirs.workspace,
            chatId,
            replayRows(450, replayMarker),
          );
        },
      });
      await waitForHeldContinuation(fixture.page, connectionCount);
      const beforeLive = await fixture.integration.client.getMessages(chatId, { limit: 1 });

      const liveContent = 'reconnect-live-during-replay';
      markPhase('publishing live rows while the continuation is held');
      const live = await fixture.integration.client.runDirectChat({
        chatId,
        content: liveContent,
        agent: fixture.integration.directAgents.openAi,
      });
      await fixture.page.waitForFunction(({ chatId, viewId, watermark }) =>
        ((globalThis as ReplayGateScope).__garconReplayGate?.events ?? []).some((value) => {
          if (!value || typeof value !== 'object') return false;
          const event = value as Record<string, unknown>;
          return event.type === 'chat-messages' && event.chatId === chatId
            && event.transcriptViewId === viewId && typeof event.firstOrdinal === 'number'
            && event.firstOrdinal > watermark;
        }),
      { chatId, viewId: beforeLive.transcriptViewId, watermark: beforeLive.lastOrdinal });
      await releaseHeldContinuation(fixture.page);
      await fixture.integration.client.waitForTurnTerminal(chatId, live.turnId);

      markPhase('verifying the reconstructed live edge');
      const expectedText = [replayMarker, liveContent, `echo:${liveContent}`];
      const canonical = await fixture.integration.client.getMessages(chatId, { limit: 100 });
      expect(canonical.transcriptViewId).toBe(beforeLive.transcriptViewId);
      const tail = canonical.messages.filter((entry) => entry.ordinal >= beforeLive.lastOrdinal);
      expect(tail.map((entry) => 'content' in entry.message ? entry.message.content : null))
        .toEqual(expectedText);
      expect(tail[0]?.ordinal).toBe(beforeLive.lastOrdinal);
      expect(tail[0]!.ordinal).toBeLessThan(tail[1]!.ordinal);
      expect(tail[1]!.ordinal).toBeLessThan(tail[2]!.ordinal);
      const expectedIds = tail.map((entry) => `${canonical.transcriptViewId}:${entry.ordinal}`);
      await fixture.page.waitForFunction(
        ({ selector, ids }) => {
          const rendered = [...document.querySelectorAll<HTMLElement>(selector)]
            .map((element) => element.dataset.chatRowId);
          return ids.every((id) => rendered.filter((entry) => entry === id).length === 1);
        },
        { selector: MESSAGE_SELECTOR, ids: expectedIds },
      );
      const mounted = await fixture.page.evaluate(
        ({ selector, ids }) => [...document.querySelectorAll<HTMLElement>(selector)]
          .filter((element) => ids.includes(element.dataset.chatRowId ?? ''))
          .map((element) => ({
            id: element.dataset.chatRowId,
            top: element.getBoundingClientRect().top,
            text: (element.textContent ?? '').trim(),
          }))
          .sort((left, right) => left.top - right.top)
          .map(({ id, text }) => ({ id, text })),
        { selector: MESSAGE_SELECTOR, ids: expectedIds },
      );
      expect(mounted).toEqual(expectedIds.map((id, index) => ({ id, text: expectedText[index] })));
      expect(transcriptReads).toEqual([]);
      assertNoUnexpectedReconnectBrowserErrors(fixture.browserErrors);
    });
  }, 180_000);

  test('[TLV5-REPLAY.07-CHROMIUM-01] refuses a held reconnect continuation from the view replaced by Reload', async () => {
    await withChromiumFixture('reconnect-retired-view', async (fixture, markPhase) => {
      const { page, integration } = fixture;
      await installReplayGate(fixture.context);
      const chatId = integration.newChatId();
      const input = 'reconnect-retired-view-original';
      const initialTurn = await integration.client.startDirectChat({
        chatId,
        content: input,
        projectPath: integration.dirs.project,
        agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(chatId, initialTurn.turnId);
      const initial = await integration.client.getMessages(chatId, { limit: 20 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`);
      await page.locator(FEED_SELECTOR).getByText(`echo:${input}`, { exact: true }).waitFor();
      await page.waitForFunction(
        () => ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > 0,
      );

      markPhase('holding the old-view replay continuation');
      const connections = await replayGateOpenCount(page);
      await armReplayGate(page, { chatId, mode: 'hold-continuation' });
      await integration.crashAndRestartGarcon({
        reusePort: true,
        beforeStart: async () => {
          appendLedgerRows(integration.dirs.workspace, chatId, replayRows(450, 'old-view-only'));
        },
      });
      await waitForHeldContinuation(page, connections);
      const held = await page.evaluate(
        () => (globalThis as ReplayGateScope).__garconReplayGate?.matchingRequests[1],
      );
      expect(held).toMatchObject({
        chatId,
        transcriptViewId: initial.transcriptViewId,
        throughOrdinal: expect.any(Number),
      });
      const heldRequestId = held?.clientRequestId;
      if (typeof heldRequestId !== 'string') throw new Error('Missing held continuation request ID');

      markPhase('rotating the view before releasing the obsolete cursor');
      const replacement = await integration.client.reloadChat(chatId);
      expect(replacement.transcriptViewId).not.toBe(initial.transcriptViewId);
      const storePage = await integration.client.getMessages(chatId, { limit: 100 });
      expect(storePage.transcriptViewId).toBe(replacement.transcriptViewId);
      expect(storePage.hasMore).toBe(false);
      const replacementIds = storePage.messages.map(
        (entry) => `${replacement.transcriptViewId}:${entry.ordinal}`,
      );
      expect(replacementIds.length).toBeGreaterThan(0);
      await releaseHeldContinuation(page);
      await page.waitForFunction(({ id, chat }) =>
        ((globalThis as ReplayGateScope).__garconReplayGate?.events ?? []).some((value) => {
          if (!value || typeof value !== 'object') return false;
          const event = value as Record<string, unknown>;
          return event.type === 'client-request-error' && event.clientRequestId === id
            && event.chatId === chat && event.code === 'STALE_TRANSCRIPT_VIEW';
        }),
      { id: heldRequestId, chat: chatId });

      markPhase('waiting for the replacement view without any retired addresses');
      await page.waitForFunction(({ selector, ids }) => {
        const feed = document.querySelector(selector);
        const rendered = [...(feed?.querySelectorAll<HTMLElement>('[data-chat-row-id]') ?? [])]
          .map((node) => node.dataset.chatRowId);
        return rendered.length === ids.length && rendered.every((id, index) => id === ids[index]);
      }, { selector: FEED_SELECTOR, ids: replacementIds });
      assertNoUnexpectedReconnectBrowserErrors(fixture.browserErrors);
    });
  }, 120_000);

  test('[TLV5-UX.11-CHROMIUM-REPLAY-01][TLV5-REPLAY.06-COMPACT-CHROMIUM-01] keeps an expanded detached reading interval through bounded reconnect replay', async () => {
    await withChromiumFixture('reconnect-detached-expanded-history', async (fixture, markPhase) => {
      await installReplayGate(fixture.context);
      await fixture.page.setViewportSize({ width: 390, height: 700 });

      markPhase('creating history beyond the bounded initial window');
      const chatId = await createLongDirectTranscript(fixture, 'detached-reconnect-history');

      markPhase('expanding and detaching the visible interval');
      await fixture.page.goto(
        `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`,
      );
      await fixture.page.locator(FEED_SELECTOR).waitFor();
      await fixture.page.waitForFunction(
        () => ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > 0,
      );
      const { expandedModelCount, initialModelCount } = await revealEarlierRows(fixture.page);
      expect(expandedModelCount).toBeGreaterThan(initialModelCount);
      const anchor = await captureDetachedAnchor(fixture.page);
      await startDetachedReplaySampler(fixture.page, anchor);

      const transcriptReads: string[] = [];
      fixture.page.on('request', (request) => {
        const url = new URL(request.url());
        if (/\/chats\/(?:combined-)?messages$/.test(url.pathname)) transcriptReads.push(url.toString());
      });
      const connectionCount = await replayGateOpenCount(fixture.page);
      await armReplayGate(fixture.page, { chatId, mode: 'hold-continuation' });
      const replayMarker = 'detached-reconnect-final-marker';
      markPhase('replaying a multi-page missed range while detached');
      await fixture.integration.crashAndRestartGarcon({
        reusePort: true,
        beforeStart: async () => {
          appendLedgerRows(
            fixture.integration.dirs.workspace,
            chatId,
            replayRows(450, replayMarker),
          );
        },
      });
      await waitForHeldContinuation(fixture.page, connectionCount);

      markPhase('advancing the server frontier with a live turn while the continuation is held');
      const liveTurnContent = 'detached-reconnect-live-turn';
      const liveTurn = await fixture.integration.client.runDirectChat({
        chatId,
        content: liveTurnContent,
        agent: fixture.integration.directAgents.openAi,
      });
      // The reply must be committed before the replacement replay's watermark.
      await fixture.integration.client.waitForTurnTerminal(chatId, liveTurn.turnId);

      markPhase('closing the held replay socket to restart from the applied cursor');
      await closeHeldContinuationSocket(fixture.page);
      await fixture.page.waitForFunction(
        (previous) =>
          ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > previous,
        connectionCount + 1,
      );
      await fixture.page.waitForFunction(
        () =>
          ((globalThis as ReplayGateScope).__garconReplayGate?.events ?? []).filter((event) => (
            event !== null
            && typeof event === 'object'
            && !Array.isArray(event)
            && (event as Record<string, unknown>).type === 'chat-subscribed'
          )).length >= 2,
      );

      const replayCapture = await fixture.page.evaluate(() => {
        const gate = (globalThis as ReplayGateScope).__garconReplayGate;
        if (!gate) throw new Error('Reconnect replay gate is unavailable.');
        return {
          matchingRequests: gate.matchingRequests,
          subscribed: gate.events.filter((event) => (
            event !== null
            && typeof event === 'object'
            && !Array.isArray(event)
            && (event as Record<string, unknown>).type === 'chat-subscribed'
          )) as Record<string, unknown>[],
        };
      });
      const heldContinuation = replayCapture.matchingRequests[1];
      const replacementSubscribe = replayCapture.matchingRequests[2];
      if (!heldContinuation || !replacementSubscribe) {
        throw new Error(
          `Expected the held continuation and its replacement subscribe: ${JSON.stringify(replayCapture.matchingRequests)}`,
        );
      }
      expect(replacementSubscribe.afterOrdinal).toBe(heldContinuation.afterOrdinal);
      expect(replacementSubscribe).not.toHaveProperty('throughOrdinal');
      const firstResponse = replayCapture.subscribed[0];
      const replacementResponse = replayCapture.subscribed[1];
      if (!firstResponse || !replacementResponse) {
        throw new Error('The replacement replay response did not arrive.');
      }
      expect(replacementResponse.throughOrdinal).toBeGreaterThan(
        firstResponse.throughOrdinal as number,
      );

      const expectedModelCount = expandedModelCount + 450 + 2;
      await fixture.page.waitForFunction(
        ({ selector, expected }) =>
          Number(document.querySelector<HTMLElement>(selector)?.dataset.chatVirtualModelCount ?? 0)
            === expected,
        { selector: SIZER_SELECTOR, expected: expectedModelCount },
      );
      await fixture.page.locator(`${FEED_SELECTOR}[aria-busy="false"]`).waitFor();
      expect(transcriptReads).toEqual([]);

      const frames = await finishDetachedReplaySampler(fixture.page);
      expectStableDetachedFrames(frames, anchor);

      const retainedAnchor = await captureDetachedAnchor(fixture.page);
      expect(retainedAnchor).toEqual(expect.objectContaining({
        key: anchor.key,
        rowId: anchor.rowId,
        text: anchor.text,
      }));
      expect(Math.abs(retainedAnchor.offset - anchor.offset)).toBeLessThanOrEqual(1);
      expect(await fixture.page.locator('[data-transcript-page-boundary="earlier"]').count())
        .toBe(0);

      markPhase('verifying the replayed live edge without pruning the interval');
      await fixture.page.locator(FEED_SELECTOR).evaluate(async (feedElement) => {
        const feed = feedElement as HTMLElement;
        feed.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 600 }));
        feed.scrollTop = feed.scrollHeight;
        feed.dispatchEvent(new Event('scroll', { bubbles: true }));
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      });
      const exactContents = [replayMarker, liveTurnContent, `echo:${liveTurnContent}`];
      for (const content of exactContents) {
        await fixture.page.waitForFunction(
          ({ selector, expected }) => [...document.querySelectorAll<HTMLElement>(selector)]
            .filter((element) => (element.textContent ?? '').trim() === expected).length === 1,
          { selector: MESSAGE_SELECTOR, expected: content },
        );
      }
      const canonical = await fixture.integration.client.getMessages(chatId, { limit: 10 });
      const tailContents = canonical.messages.map((entry) => (
        'content' in entry.message ? String(entry.message.content) : ''
      ));
      for (const content of exactContents) {
        expect(tailContents.filter((entry) => entry === content)).toHaveLength(1);
      }
      expect(canonical.messages.at(-1)?.message).toMatchObject({
        type: 'assistant-message',
        content: `echo:${liveTurnContent}`,
      });
      assertNoUnexpectedReconnectBrowserErrors(fixture.browserErrors);
    });
  }, 180_000);

  test('keeps an expanded detached prefix through same-view snapshot fallback', async () => {
    await withChromiumFixture('reconnect-detached-snapshot-fallback', async (fixture, markPhase) => {
      await installReplayGate(fixture.context);
      await fixture.page.setViewportSize({ width: 1280, height: 900 });

      markPhase('creating and expanding the transcript');
      const chatId = await createLongDirectTranscript(fixture, 'snapshot-fallback-history');
      await fixture.page.goto(
        `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`,
      );
      await fixture.page.locator(FEED_SELECTOR).waitFor();
      await fixture.page.waitForFunction(
        () => ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > 0,
      );
      const { expandedModelCount, initialModelCount } = await revealEarlierRows(fixture.page);
      expect(expandedModelCount).toBeGreaterThan(initialModelCount);
      const settledModelCount = await positionAtLoadedStart(fixture.page);
      expect(settledModelCount).toBeGreaterThanOrEqual(expandedModelCount);

      const newestPage = await fixture.integration.client.getMessages(chatId, { limit: 50 });
      const anchor = await captureDetachedAnchor(fixture.page);
      const anchorOrdinal = Number(anchor.rowId.slice(anchor.rowId.lastIndexOf(':') + 1));
      expect(anchorOrdinal).toBeLessThan(newestPage.pageOldestOrdinal);
      await startDetachedReplaySampler(fixture.page, anchor);

      const snapshotRequest = fixture.page.waitForRequest((request) => {
        if (request.method() !== 'GET') return false;
        const url = new URL(request.url());
        return url.pathname === '/api/v1/chats/messages'
          && url.searchParams.get('chatId') === chatId
          && !url.searchParams.has('beforeOrdinal');
      });
      const connectionCount = await replayGateOpenCount(fixture.page);
      await armReplayGate(fixture.page, { chatId, mode: 'force-stale-first' });

      markPhase('forcing reconnect replay into a same-view snapshot fallback');
      await fixture.integration.crashAndRestartGarcon({ reusePort: true });
      await waitForForcedStaleView(fixture.page, connectionCount);
      await snapshotRequest;
      await fixture.page.locator(`${FEED_SELECTOR}[aria-busy="false"]`).waitFor();
      await fixture.page.evaluate(async () => {
        for (let index = 0; index < 4; index += 1) {
          await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        }
      });

      const frames = await finishDetachedReplaySampler(fixture.page);
      expectStableDetachedFrames(frames, anchor);
      const retainedModelCount = await fixture.page.locator(SIZER_SELECTOR).evaluate(
        (sizer) => Number((sizer as HTMLElement).dataset.chatVirtualModelCount ?? 0),
      );
      expect(retainedModelCount).toBe(settledModelCount);
      const retainedAnchor = await captureDetachedAnchor(fixture.page);
      expect(retainedAnchor).toEqual(expect.objectContaining({
        key: anchor.key,
        rowId: anchor.rowId,
        text: anchor.text,
      }));
      expect(Math.abs(retainedAnchor.offset - anchor.offset)).toBeLessThanOrEqual(1);
      assertNoUnexpectedReconnectBrowserErrors(fixture.browserErrors);
    });
  }, 180_000);

  test('merges buffered live rows into a held same-view snapshot without moving the reader', async () => {
    await withChromiumFixture('reconnect-held-snapshot-live-tail', async (fixture, markPhase) => {
      await installReplayGate(fixture.context);
      await fixture.page.setViewportSize({ width: 390, height: 700 });

      markPhase('creating and expanding the detached transcript');
      const chatId = await createLongDirectTranscript(fixture, 'held-snapshot-live-history');
      await fixture.page.goto(
        `${fixture.integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`,
      );
      await fixture.page.locator(FEED_SELECTOR).waitFor();
      await fixture.page.waitForFunction(
        () => ((globalThis as ReplayGateScope).__garconReplayGate?.openCount ?? 0) > 0,
      );
      const { expandedModelCount, initialModelCount } = await revealEarlierRows(fixture.page);
      expect(expandedModelCount).toBeGreaterThan(initialModelCount);
      const settledModelCount = await positionAtLoadedStart(fixture.page);
      expect(settledModelCount).toBeGreaterThanOrEqual(expandedModelCount);

      const newestPage = await fixture.integration.client.getMessages(chatId, { limit: 50 });
      const anchor = await captureDetachedAnchor(fixture.page);
      const anchorOrdinal = Number(anchor.rowId.slice(anchor.rowId.lastIndexOf(':') + 1));
      expect(anchorOrdinal).toBeLessThan(newestPage.pageOldestOrdinal);
      await startDetachedReplaySampler(fixture.page, anchor);

      const heldSnapshot = await holdNextNewestTranscriptSnapshot(fixture.page, chatId);
      const connectionCount = await replayGateOpenCount(fixture.page);
      await armReplayGate(fixture.page, { chatId, mode: 'force-stale-first' });
      markPhase('holding the fallback snapshot before live publication');
      await fixture.integration.crashAndRestartGarcon({ reusePort: true });
      await waitForForcedStaleView(fixture.page, connectionCount);
      await heldSnapshot.received;

      const liveContent = 'held-snapshot-live-tail';
      markPhase('publishing a complete live turn while the snapshot is held');
      const live = await fixture.integration.client.runDirectChat({
        chatId,
        content: liveContent,
        agent: fixture.integration.directAgents.openAi,
      });
      await waitForLiveEvent(fixture.page, liveContent);
      await fixture.integration.client.waitForTurnTerminal(chatId, live.turnId);
      await waitForLiveEvent(fixture.page, `echo:${liveContent}`);
      heldSnapshot.release();

      await fixture.page.locator(`${FEED_SELECTOR}[aria-busy="false"]`).waitFor();
      await fixture.page.evaluate(async () => {
        for (let index = 0; index < 4; index += 1) {
          await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        }
      });
      const retainedModelCount = await fixture.page.locator(SIZER_SELECTOR).evaluate(
        (sizer) => Number((sizer as HTMLElement).dataset.chatVirtualModelCount ?? 0),
      );
      expect(
        retainedModelCount,
        JSON.stringify({ settledModelCount, retainedModelCount }),
      ).toBe(settledModelCount + 2);
      const frames = await finishDetachedReplaySampler(fixture.page);
      expectStableDetachedFrames(frames, anchor);

      const retainedAnchor = await captureDetachedAnchor(fixture.page);
      expect(retainedAnchor).toEqual(expect.objectContaining({
        key: anchor.key,
        rowId: anchor.rowId,
        text: anchor.text,
      }));
      expect(Math.abs(retainedAnchor.offset - anchor.offset)).toBeLessThanOrEqual(1);

      markPhase('verifying the buffered live suffix at the live edge');
      await fixture.page.locator(FEED_SELECTOR).evaluate(async (feedElement) => {
        const feed = feedElement as HTMLElement;
        feed.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 600 }));
        feed.scrollTop = feed.scrollHeight;
        feed.dispatchEvent(new Event('scroll', { bubbles: true }));
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      });
      await fixture.page.waitForFunction(
        ({ selector, user, assistant }) => {
          const texts = [...document.querySelectorAll<HTMLElement>(selector)]
            .map((element) => (element.textContent ?? '').trim());
          return texts.filter((text) => text === user).length === 1
            && texts.filter((text) => text === assistant).length === 1;
        },
        { selector: MESSAGE_SELECTOR, user: liveContent, assistant: `echo:${liveContent}` },
      );
      const liveRows = await fixture.page.locator(MESSAGE_SELECTOR).evaluateAll(
        (elements, expected) => elements
          .map((element) => ({
            rowId: (element as HTMLElement).dataset.chatRowId ?? '',
            text: (element.textContent ?? '').trim(),
            top: element.getBoundingClientRect().top,
          }))
          .filter((row) => row.text === expected.user || row.text === expected.assistant)
          .sort((left, right) => left.top - right.top),
        { user: liveContent, assistant: `echo:${liveContent}` },
      );
      expect(liveRows.map((row) => row.text)).toEqual([liveContent, `echo:${liveContent}`]);
      const liveOrdinals = liveRows.map((row) => Number(row.rowId.slice(row.rowId.lastIndexOf(':') + 1)));
      expect(liveOrdinals.every(Number.isFinite)).toBe(true);
      expect(liveOrdinals[0]).toBeLessThan(liveOrdinals[1]!);

      const canonical = await fixture.integration.client.getMessages(chatId, { limit: 10 });
      expect(canonical.messages.slice(-2).map((entry) => entry.message)).toMatchObject([
        { type: 'user-message', content: liveContent },
        { type: 'assistant-message', content: `echo:${liveContent}` },
      ]);
      assertNoUnexpectedReconnectBrowserErrors(fixture.browserErrors);
    });
  }, 180_000);
});
