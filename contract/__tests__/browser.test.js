import { describe, expect, it } from 'bun:test';
import {
  BROWSER_MAX_POLICY_SITES,
  BROWSER_MAX_FRAME_JPEG_BYTES,
  parseBrowserPreviewClientMessage,
  parseBrowserPreviewServerMessage,
  isValidBrowserInputEvent,
  isValidBrowserViewport,
  parseBrowserCloseResponse,
  parseBrowserList,
  parseBrowserPolicyDocument,
  parseBrowserStreamClientMessage,
  parseBrowserStreamServerMessage,
  parseBrowserTab,
  parseBrowserTabResponse,
} from '../browser.ts';
import { parsePrimaryWsClientMessage, parsePrimaryWsServerMessage } from '../ws-protocol.ts';

const remoteId = '22222222-2222-4222-8222-222222222222';
const runtimeId = 'runtime-1';

function tab(overrides = {}) {
  return {
    tabId: 'a1b2c3d4e5f6',
    url: 'http://localhost:3000/',
    title: 'Example',
    loading: false,
    canGoBack: true,
    canGoForward: false,
    holder: 'user',
    openedBy: 'user',
    viewport: { width: 1280, height: 800, deviceScaleFactor: 1 },
    dialog: null,
    downloads: [],
    createdAtMs: 1_765_000_000_000,
    ...overrides,
  };
}

describe('browser tab contract', () => {
  it('round-trips a tab with a prompt dialog and downloads', () => {
    const value = tab({
      holder: 'agent',
      openedBy: 'agent',
      dialog: { dialogId: 'first', kind: 'prompt', message: 'Name?', defaultPrompt: 'x' },
      downloads: [
        { id: 'd1', fileName: 'report.pdf', url: 'https://example.com/r', state: 'completed', path: '/tmp/r.pdf' },
        { id: 'd2', fileName: 'big.zip', url: 'https://example.com/b', state: 'in-progress' },
      ],
    });
    expect(parseBrowserTab(JSON.parse(JSON.stringify(value)))).toEqual(value);
  });

  it('rejects unknown enums, extra keys and out-of-range viewports', () => {
    expect(parseBrowserTab(tab({ holder: 'someone' }))).toBeNull();
    expect(parseBrowserTab(tab({ openedBy: 'none' }))).toBeNull();
    expect(parseBrowserTab(tab({ extra: true }))).toBeNull();
    expect(parseBrowserTab(tab({ dialog: { kind: 'toast', message: '' } }))).toBeNull();
    expect(parseBrowserTab(tab({ downloads: [{ id: 'd', fileName: 'f', url: 'u', state: 'paused' }] }))).toBeNull();
    expect(parseBrowserTab(tab({ viewport: { width: 100, height: 800, deviceScaleFactor: 1 } }))).toBeNull();
    expect(parseBrowserTab(tab({ tabId: '' }))).toBeNull();
    expect(isValidBrowserViewport({ width: 3840, height: 2160, deviceScaleFactor: 1 })).toBe(true);
    expect(isValidBrowserViewport({ width: 2200, height: 1200, deviceScaleFactor: 2 })).toBe(false);
    expect(isValidBrowserViewport({ width: 3841, height: 2400, deviceScaleFactor: 3 })).toBe(false);
    expect(isValidBrowserViewport({ width: 200, height: 150, deviceScaleFactor: 0.4 })).toBe(false);
  });

  it('parses lists, tab responses and close responses', () => {
    const list = { runtimeId, available: false, unavailableReason: 'Install Chromium.', maxTabs: 8, tabs: [tab()] };
    expect(parseBrowserList(list)).toEqual(list);
    expect(parseBrowserList({ ...list, tabs: [tab(), tab()] })).toBeNull();
    expect(parseBrowserList({ ...list, unavailableReason: undefined })).toBeNull();
    expect(parseBrowserTabResponse({ runtimeId, tab: tab() })).toEqual({ runtimeId, tab: tab() });
    expect(parseBrowserTabResponse({ runtimeId: '', tab: tab() })).toBeNull();
    expect(parseBrowserCloseResponse({ runtimeId, tabId: 't', closed: true })).toEqual({ runtimeId, tabId: 't', closed: true });
    expect(parseBrowserCloseResponse({ runtimeId, tabId: 't', closed: 'yes' })).toBeNull();
  });

  it('parses the policy document with nullable site permissions', () => {
    const document = {
      policy: {
        defaults: { access: 'allow', downloads: 'allow', uploads: 'deny' },
        sites: [{ pattern: '*.example.com', access: 'deny', downloads: null, uploads: null }],
      },
    };
    expect(parseBrowserPolicyDocument(document)).toEqual(document);
    expect(parseBrowserPolicyDocument({ policy: { ...document.policy, defaults: { access: 'maybe', downloads: 'allow', uploads: 'deny' } } })).toBeNull();
    const tooMany = Array.from({ length: BROWSER_MAX_POLICY_SITES + 1 }, (_, index) => ({
      pattern: `site${index}.example.com`, access: null, downloads: null, uploads: null,
    }));
    expect(parseBrowserPolicyDocument({ policy: { ...document.policy, sites: tooMany } })).toBeNull();
  });
});

describe('browser stream contract', () => {
  it('separates ticket control and preview credit and bounds identities and frames', () => {
    const request = { type: 'browser-preview-ticket-request', requestId: 'request' };
    const reply = { type: 'browser-preview-ticket', requestId: 'request', ticket: 'test' };
    expect(parsePrimaryWsClientMessage(request)).toEqual(request);
    expect(parsePrimaryWsServerMessage(reply)).toEqual(reply);
    const retired = { type: 'browser-preview-retired', requestId: 'request' };
    expect(parsePrimaryWsServerMessage(retired)).toEqual(retired);
    expect(parsePrimaryWsServerMessage({ ...retired, requestId: '' })).toBeNull();
    expect(parsePrimaryWsServerMessage({ ...retired, ticket: 'test' })).toBeNull();
    expect(parseBrowserPreviewServerMessage(retired)).toBeNull();
    expect(parsePrimaryWsClientMessage({ ...request, requestId: 'é'.repeat(65) })).toBeNull();
    expect(parseBrowserPreviewClientMessage(request)).toBeNull();
    expect(parseBrowserPreviewServerMessage(reply)).toBeNull();
    const ack = { type: 'browser-frame-ack', executorId: 'local', runtimeId, tabId: 't', watchId: 'w', seq: 4 };
    const frame = { ...ack, type: 'browser-frame', dataBase64: 'AAAA', width: 1280, height: 800, viewportWidth: 1280, viewportHeight: 800 };
    expect(parseBrowserPreviewClientMessage(ack)).toEqual(ack);
    expect(parseBrowserPreviewServerMessage(frame)).toBeNull();
    expect(parsePrimaryWsClientMessage(ack)).toBeNull();
    expect(parsePrimaryWsServerMessage(frame)).toBeNull();
    expect(parseBrowserPreviewClientMessage({ ...ack, watchId: '' })).toBeNull();
    expect(parseBrowserPreviewClientMessage({ ...ack, runtimeId: null })).toBeNull();
    expect(parseBrowserPreviewClientMessage({ ...ack, extra: true })).toBeNull();
    expect(parseBrowserPreviewClientMessage({ ...ack, seq: 2 ** 53 })).toBeNull();
    const refusal = { type: 'browser-preview-ticket-refused', requestId: 'request', retryAfterMs: 1000 };
    expect(parsePrimaryWsServerMessage(refusal)).toEqual(refusal);
    for (const retryAfterMs of [0, 1001, 1.5, '1'])
      expect(parsePrimaryWsServerMessage({ ...refusal, retryAfterMs })).toBeNull();
  });

  it('reads bounded binary preview messages within the supplied view', async () => {
    const buffer = await Bun.file(new URL('../fixtures/browser-preview-frame.bin', import.meta.url)).arrayBuffer();
    const header = { type: 'browser-frame', executorId: 'local', runtimeId: 'r1', tabId: 't1', watchId: 'w1',
      seq: 42, width: 1280, height: 720, viewportWidth: 1280, viewportHeight: 720 };
    const expected = { ...header, jpeg: new Uint8Array([255, 216, 0, 128, 255, 217]) };
    expect(parseBrowserPreviewServerMessage(buffer)).toEqual(expected);
    const padded = new Uint8Array(buffer.byteLength + 8);
    padded.set(new Uint8Array(buffer), 3);
    const view = padded.subarray(3, -5);
    expect(parseBrowserPreviewServerMessage(view)).toEqual(expected);
    expect(parseBrowserPreviewServerMessage(view).jpeg.buffer).toBe(padded.buffer);
    for (const length of [0, 3, 4, view.length - 6])
      expect(parseBrowserPreviewServerMessage(view.subarray(0, length))).toBeNull();
    const encode = (fields, length, size = 1) => {
      const bytes = new TextEncoder().encode(JSON.stringify({ ...header, ...fields }).padEnd(length));
      const wire = new Uint8Array(4 + bytes.length + size);
      new DataView(wire.buffer).setUint32(0, bytes.length);
      wire.set(bytes, 4);
      return wire;
    };
    expect(parseBrowserPreviewServerMessage(encode({}, 4096, BROWSER_MAX_FRAME_JPEG_BYTES))).toBeTruthy();
    for (const wire of [encode({}, 4097), encode({}, 0, BROWSER_MAX_FRAME_JPEG_BYTES + 1),
      encode({ extra: true }), encode({ seq: 2 ** 53 }), encode({ width: -1 }), encode({ viewportHeight: -1 }),
      encode({ watchId: '' }), encode({}).fill(255, 4, 5), encode({}).fill(255, 0, 4)])
      expect(parseBrowserPreviewServerMessage(wire)).toBeNull();
    expect(parseBrowserTab(tab({ dialog: { kind: 'prompt', message: 'text' } }))).toBeNull();
  });
  it('parses every server message and keeps malformed browser frames out of the chat stream', () => {
    const messages = [
      { type: 'browser-tab-updated', executorId: 'local', runtimeId, tab: tab() },
      { type: 'browser-tab-closed', executorId: remoteId, runtimeId, tabId: 't', reason: 'browser-exited' },
      {
        type: 'browser-resize-result', executorId: 'local', runtimeId, tabId: 't', resizeId: 'r',
        ok: true, code: null, message: null, retryable: false,
      },
      { type: 'browser-runtime-changed', executorId: remoteId },
      { type: 'browser-error', executorId: 'local', tabId: 't', code: 'BROWSER_AGENT_IN_CONTROL', message: 'An agent is using this tab.' },
      { type: 'browser-error', executorId: 'local', tabId: null, code: 'BROWSER_UNAVAILABLE', message: 'Unavailable.' },
    ];
    for (const message of messages) {
      expect(parseBrowserStreamServerMessage(message)).toEqual(message);
      expect(parsePrimaryWsServerMessage(message)).toEqual(message);
    }
    expect(parseBrowserStreamServerMessage({ ...messages[1], reason: 'gone' })).toBeNull();
    expect(parseBrowserStreamServerMessage({ ...messages[2], dataBase64: 'AAA' })).toBeNull();
    expect(parsePrimaryWsServerMessage({ ...messages[2], retryable: true })).toBeNull();
    expect(parsePrimaryWsServerMessage({ ...messages[2], ok: false })).toBeNull();
    expect(parseBrowserStreamServerMessage({ ...messages[0], executorId: 'remote' })).toBeNull();
    expect(parsePrimaryWsServerMessage({ type: 'browser-frame', executorId: 'local' })).toBeNull();
  });

  it('validates client messages and input events like the Rust contract', () => {
    const input = {
      type: 'browser-input', executorId: 'local', runtimeId, tabId: 't',
      event: { kind: 'mouse', action: 'down', x: 10.5, y: 20, button: 'left', buttons: 1, clickCount: 2, modifiers: 10 },
    };
    expect(parseBrowserStreamClientMessage(input)).toEqual(input);
    expect(parsePrimaryWsClientMessage(input)).toEqual(input);
    expect(parseBrowserStreamClientMessage({ type: 'browser-watch', executorId: 'local', tabId: 't', watchId: 'w' }))
      .toEqual({ type: 'browser-watch', executorId: 'local', runtimeId: null, tabId: 't', watchId: 'w' });
    expect(parseBrowserStreamClientMessage({ type: 'browser-frame-ack', executorId: 'local', tabId: 't', seq: -1 })).toBeNull();
    expect(parseBrowserStreamClientMessage({
      type: 'browser-resize', executorId: 'local', runtimeId: null, tabId: 't', resizeId: 'r',
      viewport: { width: 800, height: 600, deviceScaleFactor: 2 },
    })).not.toBeNull();
    expect(isValidBrowserInputEvent({ kind: 'key', action: 'down', key: 'a', code: 'KeyA', modifiers: 0, repeat: false })).toBe(true);
    expect(isValidBrowserInputEvent({ kind: 'key', action: 'down', key: '', code: '', modifiers: 0, repeat: false })).toBe(false);
    expect(isValidBrowserInputEvent({ kind: 'mouse', action: 'down', x: 0, y: 0, button: 'left', buttons: 1, clickCount: 4, modifiers: 0 })).toBe(false);
    expect(isValidBrowserInputEvent({ kind: 'wheel', x: 0, y: 0, deltaX: 0, deltaY: 1e9, modifiers: 0 })).toBe(false);
    expect(isValidBrowserInputEvent({ kind: 'text', text: '' })).toBe(false);
    expect(isValidBrowserInputEvent({ kind: 'mouse', action: 'down', x: 0, y: 0, button: 'left', buttons: 1, clickCount: 1, modifiers: 16 })).toBe(false);
  });
});
