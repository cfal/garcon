
import { isExecutorId } from './executors.js';
import { isRecord } from './json.js';

export const BROWSER_MAX_TABS = 8;
export const BROWSER_MAX_FRAME_JPEG_BYTES = 1_179_648;
export const BROWSER_MAX_URL_BYTES = 8 * 1024;
export const BROWSER_MAX_TEXT_BYTES = 64 * 1024;
export const BROWSER_MAX_POLICY_SITES = 200;
export const BROWSER_MAX_PATTERN_BYTES = 256;
export const BROWSER_MAX_COORDINATE = 100_000;
export const BROWSER_MAX_ID_BYTES = 128;
const MAX_KEY_BYTES = 64;

export const BROWSER_VIEWPORT_LIMITS = Object.freeze({
  minWidth: 200,
  maxWidth: 3840,
  minHeight: 150,
  maxHeight: 2400,
  minScale: 0.5,
  maxScale: 3,
  maxPhysicalPixels: 3840 * 2160,
});

export const BROWSER_INPUT_MODIFIERS = Object.freeze({
  alt: 1,
  control: 2,
  meta: 4,
  shift: 8,
});

export type BrowserHolder = 'none' | 'user' | 'agent';
export type BrowserOpener = 'user' | 'agent';
export type BrowserDialogKind = 'alert' | 'confirm' | 'prompt' | 'beforeunload';
export type BrowserDownloadState = 'in-progress' | 'completed' | 'canceled' | 'denied';
export type BrowserCloseReason = 'closed' | 'crashed' | 'idle' | 'browser-exited';
export type BrowserControlAction = 'take' | 'release';
export type BrowserPermission = 'allow' | 'deny';

export interface BrowserViewport {
  readonly width: number;
  readonly height: number;
  readonly deviceScaleFactor: number;
}

export interface BrowserDialog {
  readonly dialogId: string;
  readonly kind: BrowserDialogKind;
  readonly message: string;
  readonly defaultPrompt?: string;
}

export interface BrowserDownload {
  readonly id: string;
  readonly fileName: string;
  readonly url: string;
  readonly state: BrowserDownloadState;
  readonly path?: string;
}

export interface BrowserTab {
  readonly tabId: string;
  readonly url: string;
  readonly title: string;
  readonly loading: boolean;
  readonly canGoBack: boolean;
  readonly canGoForward: boolean;
  readonly holder: BrowserHolder;
  readonly openedBy: BrowserOpener;
  readonly viewport: BrowserViewport;
  readonly dialog: BrowserDialog | null;
  readonly downloads: readonly BrowserDownload[];
  readonly createdAtMs: number;
}

export interface BrowserList {
  readonly runtimeId: string;
  readonly available: boolean;
  readonly unavailableReason: string | null;
  readonly maxTabs: number;
  readonly tabs: readonly BrowserTab[];
}

export interface BrowserAgentTab {
  readonly tabId: string;
  readonly holder: BrowserHolder;
  readonly dialogId: string | null;
}

export interface BrowserAgentList extends Omit<BrowserList, 'tabs'> {
  readonly tabs: readonly BrowserAgentTab[];
}

export interface BrowserAgentTabResponse {
  readonly runtimeId: string;
  readonly tab: BrowserAgentTab;
}

export interface BrowserAgentAutomationResponse extends BrowserAgentTabResponse {
  readonly result:
    | { readonly kind: 'done' }
    | { readonly kind: 'snapshot'; readonly text: string; readonly truncated: boolean; readonly refCount: number }
    | { readonly kind: 'evaluated'; readonly valueJson: string | null; readonly truncated: boolean }
    | { readonly kind: 'screenshot'; readonly pngBase64: string; readonly width: number; readonly height: number };
}

export interface BrowserTabResponse {
  readonly runtimeId: string;
  readonly tab: BrowserTab;
}

export interface BrowserCloseResponse {
  readonly runtimeId: string;
  readonly tabId: string;
  readonly closed: boolean;
}

export type BrowserNavigation =
  | { readonly kind: 'url'; readonly url: string }
  | { readonly kind: 'back' }
  | { readonly kind: 'forward' }
  | { readonly kind: 'reload' }
  | { readonly kind: 'stop' };

export interface BrowserSitePermissions {
  readonly access: BrowserPermission;
  readonly downloads: BrowserPermission;
  readonly uploads: BrowserPermission;
}

export interface BrowserSiteRule {
  readonly pattern: string;
  readonly access: BrowserPermission | null;
  readonly downloads: BrowserPermission | null;
  readonly uploads: BrowserPermission | null;
}

export interface BrowserAgentPolicy {
  readonly defaults: BrowserSitePermissions;
  readonly sites: readonly BrowserSiteRule[];
}

export interface BrowserPolicyDocument {
  readonly policy: BrowserAgentPolicy;
}

export interface BrowserOpenHttpRequest {
  readonly executorId: string;
  readonly url: string | null;
  readonly viewport: BrowserViewport | null;
}

export interface BrowserHttpTarget {
  readonly executorId: string;
  readonly runtimeId: string | null;
  readonly tabId: string;
}

export interface BrowserNavigateHttpRequest extends BrowserHttpTarget {
  readonly navigation: BrowserNavigation;
}

export interface BrowserControlHttpRequest extends BrowserHttpTarget {
  readonly action: BrowserControlAction;
}

export interface BrowserDialogHttpRequest extends BrowserHttpTarget {
  readonly dialogId: string;
  readonly accept: boolean;
  readonly promptText: string | null;
}

export type BrowserMouseAction = 'move' | 'down' | 'up';
export type BrowserMouseButton = 'none' | 'left' | 'middle' | 'right';
export type BrowserKeyAction = 'down' | 'up';

export type BrowserInputEvent =
  | {
      readonly kind: 'mouse';
      readonly action: BrowserMouseAction;
      readonly x: number;
      readonly y: number;
      readonly button: BrowserMouseButton;
      readonly buttons: number;
      readonly clickCount: number;
      readonly modifiers: number;
    }
  | {
      readonly kind: 'wheel';
      readonly x: number;
      readonly y: number;
      readonly deltaX: number;
      readonly deltaY: number;
      readonly modifiers: number;
    }
  | {
      readonly kind: 'key';
      readonly action: BrowserKeyAction;
      readonly key: string;
      readonly code: string;
      readonly modifiers: number;
      readonly repeat: boolean;
    }
  | { readonly kind: 'text'; readonly text: string };

export type BrowserStreamClientMessage =
  | {
      readonly type: 'browser-watch';
      readonly watchId: string;
      readonly executorId: string;
      readonly runtimeId: string | null;
      readonly tabId: string;
    }
  | {
      readonly type: 'browser-unwatch';
      readonly watchId: string;
      readonly executorId: string;
      readonly tabId: string;
    }
  | {
      readonly type: 'browser-input';
      readonly executorId: string;
      readonly runtimeId: string | null;
      readonly tabId: string;
      readonly event: BrowserInputEvent;
    }
  | {
      readonly type: 'browser-resize';
      readonly resizeId: string;
      readonly executorId: string;
      readonly runtimeId: string | null;
      readonly tabId: string;
      readonly viewport: BrowserViewport;
    };

interface BrowserFrameIdentity {
  readonly executorId: string;
  readonly runtimeId: string;
  readonly tabId: string;
  readonly watchId: string;
  readonly seq: number;
}

export interface BrowserFrameMessage extends BrowserFrameIdentity {
  readonly type: 'browser-frame';
  readonly jpeg: Uint8Array<ArrayBuffer>;
  readonly width: number;
  readonly height: number;
  readonly viewportWidth: number;
  readonly viewportHeight: number;
}

export type BrowserPreviewServerMessage = BrowserFrameMessage;
export type BrowserPreviewClientMessage = BrowserFrameIdentity & {
  readonly type: 'browser-frame-ack';
};

export type BrowserStreamServerMessage =
  | {
      readonly type: 'browser-tab-updated';
      readonly executorId: string;
      readonly runtimeId: string;
      readonly tab: BrowserTab;
    }
  | {
      readonly type: 'browser-tab-closed';
      readonly executorId: string;
      readonly runtimeId: string;
      readonly tabId: string;
      readonly reason: BrowserCloseReason;
    }
  | {
      readonly type: 'browser-resize-result';
      readonly resizeId: string;
      readonly executorId: string;
      readonly runtimeId: string | null;
      readonly tabId: string;
      readonly ok: boolean;
      readonly code: string | null;
      readonly message: string | null;
      readonly retryable: boolean;
    }
  | { readonly type: 'browser-runtime-changed'; readonly executorId: string }
  | {
      readonly type: 'browser-error';
      readonly executorId: string | null;
      readonly tabId: string | null;
      readonly code: string;
      readonly message: string;
    };

export type BrowserStreamClientMessageType = BrowserStreamClientMessage['type'];
export type BrowserStreamServerMessageType = BrowserStreamServerMessage['type'];

const CLIENT_TYPE_RECORD = {
  'browser-watch': true,
  'browser-unwatch': true,
  'browser-input': true,
  'browser-resize': true,
} satisfies Record<BrowserStreamClientMessageType, true>;

const SERVER_TYPE_RECORD = {
  'browser-tab-updated': true,
  'browser-tab-closed': true,
  'browser-resize-result': true,
  'browser-runtime-changed': true,
  'browser-error': true,
} satisfies Record<BrowserStreamServerMessageType, true>;

export const BROWSER_STREAM_CLIENT_MESSAGE_TYPES = Object.freeze(
  Object.keys(CLIENT_TYPE_RECORD) as BrowserStreamClientMessageType[],
);
export const BROWSER_STREAM_SERVER_MESSAGE_TYPES = Object.freeze(
  Object.keys(SERVER_TYPE_RECORD) as BrowserStreamServerMessageType[],
);

const CLIENT_TYPES = new Set<string>(BROWSER_STREAM_CLIENT_MESSAGE_TYPES);
const SERVER_TYPES = new Set<string>(BROWSER_STREAM_SERVER_MESSAGE_TYPES);

export function isBrowserStreamClientMessageType(
  value: unknown,
): value is BrowserStreamClientMessageType {
  return typeof value === 'string' && CLIENT_TYPES.has(value);
}

export function isBrowserStreamServerMessageType(
  value: unknown,
): value is BrowserStreamServerMessageType {
  return typeof value === 'string' && SERVER_TYPES.has(value);
}

const HOLDERS: ReadonlySet<unknown> = new Set<BrowserHolder>(['none', 'user', 'agent']);
const OPENERS: ReadonlySet<unknown> = new Set<BrowserOpener>(['user', 'agent']);
const DIALOG_KINDS: ReadonlySet<unknown> = new Set<BrowserDialogKind>([
  'alert',
  'confirm',
  'prompt',
  'beforeunload',
]);
const DOWNLOAD_STATES: ReadonlySet<unknown> = new Set<BrowserDownloadState>([
  'in-progress',
  'completed',
  'canceled',
  'denied',
]);
const CLOSE_REASONS: ReadonlySet<unknown> = new Set<BrowserCloseReason>([
  'closed',
  'crashed',
  'idle',
  'browser-exited',
]);
const PERMISSIONS: ReadonlySet<unknown> = new Set<BrowserPermission>(['allow', 'deny']);
const MOUSE_ACTIONS: ReadonlySet<unknown> = new Set<BrowserMouseAction>(['move', 'down', 'up']);
const MOUSE_BUTTONS: ReadonlySet<unknown> = new Set<BrowserMouseButton>([
  'none',
  'left',
  'middle',
  'right',
]);
const KEY_ACTIONS: ReadonlySet<unknown> = new Set<BrowserKeyAction>(['down', 'up']);

function hasOnlyKeys(value: Record<string, unknown>, allowed: readonly string[]): boolean {
  return Object.keys(value).every((key) => allowed.includes(key));
}

function utf8ByteLength(value: string): number {
  return new TextEncoder().encode(value).byteLength;
}

export function isValidBrowserId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && utf8ByteLength(value) <= BROWSER_MAX_ID_BYTES;
}

function isNullableIdentifier(value: unknown): value is string | null {
  return value === null || isValidBrowserId(value);
}

function isSafeNonNegativeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isBoundedInteger(value: unknown, max: number): value is number {
  return isSafeNonNegativeInteger(value) && value <= max;
}

function isCoordinate(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && Math.abs(value) <= BROWSER_MAX_COORDINATE;
}

function isNonNegativeFinite(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0;
}

export function isValidBrowserViewport(value: unknown): value is BrowserViewport {
  if (!isRecord(value) || !hasOnlyKeys(value, ['width', 'height', 'deviceScaleFactor'])) return false;
  const limits = BROWSER_VIEWPORT_LIMITS;
  return (
    isSafeNonNegativeInteger(value.width) &&
    value.width >= limits.minWidth &&
    value.width <= limits.maxWidth &&
    isSafeNonNegativeInteger(value.height) &&
    value.height >= limits.minHeight &&
    value.height <= limits.maxHeight &&
    typeof value.deviceScaleFactor === 'number' &&
    Number.isFinite(value.deviceScaleFactor) &&
    value.deviceScaleFactor >= limits.minScale &&
    value.deviceScaleFactor <= limits.maxScale &&
    value.width * value.height * value.deviceScaleFactor ** 2 <= limits.maxPhysicalPixels
  );
}

function parseViewport(value: unknown): BrowserViewport | null {
  return isValidBrowserViewport(value)
    ? { width: value.width, height: value.height, deviceScaleFactor: value.deviceScaleFactor }
    : null;
}

function parseDialog(value: unknown): BrowserDialog | null | undefined {
  if (value === null) return null;
  if (!isRecord(value) || !hasOnlyKeys(value, ['dialogId', 'kind', 'message', 'defaultPrompt']) || !isValidBrowserId(value.dialogId)) return undefined;
  if (!DIALOG_KINDS.has(value.kind) || typeof value.message !== 'string') return undefined;
  if (value.defaultPrompt !== undefined && typeof value.defaultPrompt !== 'string') return undefined;
  return {
    kind: value.kind as BrowserDialogKind,
    dialogId: value.dialogId,
    message: value.message,
    ...(value.defaultPrompt === undefined ? {} : { defaultPrompt: value.defaultPrompt }),
  };
}

function parseDownload(value: unknown): BrowserDownload | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['id', 'fileName', 'url', 'state', 'path'])) return null;
  if (!isValidBrowserId(value.id) || typeof value.fileName !== 'string' || typeof value.url !== 'string')
    return null;
  if (!DOWNLOAD_STATES.has(value.state)) return null;
  if (value.path !== undefined && typeof value.path !== 'string') return null;
  return {
    id: value.id,
    fileName: value.fileName,
    url: value.url,
    state: value.state as BrowserDownloadState,
    ...(value.path === undefined ? {} : { path: value.path }),
  };
}

const TAB_KEYS = [
  'tabId',
  'url',
  'title',
  'loading',
  'canGoBack',
  'canGoForward',
  'holder',
  'openedBy',
  'viewport',
  'dialog',
  'downloads',
  'createdAtMs',
] as const;

export function parseBrowserTab(value: unknown): BrowserTab | null {
  if (!isRecord(value) || !hasOnlyKeys(value, TAB_KEYS)) return null;
  if (!isValidBrowserId(value.tabId) || typeof value.url !== 'string' || typeof value.title !== 'string')
    return null;
  if (
    typeof value.loading !== 'boolean' ||
    typeof value.canGoBack !== 'boolean' ||
    typeof value.canGoForward !== 'boolean'
  )
    return null;
  if (!HOLDERS.has(value.holder) || !OPENERS.has(value.openedBy)) return null;
  const viewport = parseViewport(value.viewport);
  const dialog = parseDialog(value.dialog);
  if (!viewport || dialog === undefined || !Array.isArray(value.downloads)) return null;
  const downloads: BrowserDownload[] = [];
  for (const entry of value.downloads) {
    const download = parseDownload(entry);
    if (!download) return null;
    downloads.push(download);
  }
  if (!isSafeNonNegativeInteger(value.createdAtMs)) return null;
  return {
    tabId: value.tabId,
    url: value.url,
    title: value.title,
    loading: value.loading,
    canGoBack: value.canGoBack,
    canGoForward: value.canGoForward,
    holder: value.holder as BrowserHolder,
    openedBy: value.openedBy as BrowserOpener,
    viewport,
    dialog,
    downloads,
    createdAtMs: value.createdAtMs,
  };
}

export function parseBrowserList(value: unknown): BrowserList | null {
  if (
    !isRecord(value) ||
    !hasOnlyKeys(value, ['runtimeId', 'available', 'unavailableReason', 'maxTabs', 'tabs'])
  )
    return null;
  if (!isValidBrowserId(value.runtimeId) || typeof value.available !== 'boolean') return null;
  if (value.unavailableReason !== null && typeof value.unavailableReason !== 'string') return null;
  if (!isSafeNonNegativeInteger(value.maxTabs) || !Array.isArray(value.tabs)) return null;
  const tabs: BrowserTab[] = [];
  const seen = new Set<string>();
  for (const entry of value.tabs) {
    const tab = parseBrowserTab(entry);
    if (!tab || seen.has(tab.tabId)) return null;
    seen.add(tab.tabId);
    tabs.push(tab);
  }
  return {
    runtimeId: value.runtimeId,
    available: value.available,
    unavailableReason: value.unavailableReason as string | null,
    maxTabs: value.maxTabs,
    tabs,
  };
}

export function parseBrowserTabResponse(value: unknown): BrowserTabResponse | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['runtimeId', 'tab'])) return null;
  const tab = parseBrowserTab(value.tab);
  return isValidBrowserId(value.runtimeId) && tab ? { runtimeId: value.runtimeId, tab } : null;
}

export function parseBrowserCloseResponse(value: unknown): BrowserCloseResponse | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['runtimeId', 'tabId', 'closed'])) return null;
  return isValidBrowserId(value.runtimeId) && isValidBrowserId(value.tabId) && typeof value.closed === 'boolean'
    ? { runtimeId: value.runtimeId, tabId: value.tabId, closed: value.closed }
    : null;
}

function parsePermission(value: unknown): BrowserPermission | null {
  return PERMISSIONS.has(value) ? (value as BrowserPermission) : null;
}

function parseOptionalPermission(value: unknown): BrowserPermission | null | undefined {
  if (value === null || value === undefined) return null;
  return parsePermission(value) ?? undefined;
}

export function parseBrowserAgentPolicy(value: unknown): BrowserAgentPolicy | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['defaults', 'sites'])) return null;
  const defaults = value.defaults;
  if (!isRecord(defaults) || !hasOnlyKeys(defaults, ['access', 'downloads', 'uploads'])) return null;
  const access = parsePermission(defaults.access);
  const downloads = parsePermission(defaults.downloads);
  const uploads = parsePermission(defaults.uploads);
  if (!access || !downloads || !uploads || !Array.isArray(value.sites)) return null;
  if (value.sites.length > BROWSER_MAX_POLICY_SITES) return null;
  const sites: BrowserSiteRule[] = [];
  for (const entry of value.sites) {
    if (!isRecord(entry) || !hasOnlyKeys(entry, ['pattern', 'access', 'downloads', 'uploads']))
      return null;
    if (typeof entry.pattern !== 'string' || entry.pattern.length === 0) return null;
    const rule = {
      pattern: entry.pattern,
      access: parseOptionalPermission(entry.access),
      downloads: parseOptionalPermission(entry.downloads),
      uploads: parseOptionalPermission(entry.uploads),
    };
    if (rule.access === undefined || rule.downloads === undefined || rule.uploads === undefined)
      return null;
    sites.push(rule as BrowserSiteRule);
  }
  return { defaults: { access, downloads, uploads }, sites };
}

export function parseBrowserPolicyDocument(value: unknown): BrowserPolicyDocument | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['policy'])) return null;
  const policy = parseBrowserAgentPolicy(value.policy);
  return policy ? { policy } : null;
}

export function isValidBrowserInputEvent(value: unknown): value is BrowserInputEvent {
  if (!isRecord(value)) return false;
  const modifiers = (candidate: unknown) => isBoundedInteger(candidate, 15);
  switch (value.kind) {
    case 'mouse':
      return (
        hasOnlyKeys(value, ['kind', 'action', 'x', 'y', 'button', 'buttons', 'clickCount', 'modifiers']) &&
        MOUSE_ACTIONS.has(value.action) &&
        isCoordinate(value.x) &&
        isCoordinate(value.y) &&
        MOUSE_BUTTONS.has(value.button) &&
        isBoundedInteger(value.buttons, 255) &&
        isBoundedInteger(value.clickCount, 3) &&
        modifiers(value.modifiers)
      );
    case 'wheel':
      return (
        hasOnlyKeys(value, ['kind', 'x', 'y', 'deltaX', 'deltaY', 'modifiers']) &&
        isCoordinate(value.x) &&
        isCoordinate(value.y) &&
        isCoordinate(value.deltaX) &&
        isCoordinate(value.deltaY) &&
        modifiers(value.modifiers)
      );
    case 'key':
      return (
        hasOnlyKeys(value, ['kind', 'action', 'key', 'code', 'modifiers', 'repeat']) &&
        KEY_ACTIONS.has(value.action) &&
        typeof value.key === 'string' &&
        value.key.length > 0 &&
        utf8ByteLength(value.key) <= MAX_KEY_BYTES &&
        typeof value.code === 'string' &&
        utf8ByteLength(value.code) <= MAX_KEY_BYTES &&
        modifiers(value.modifiers) &&
        typeof value.repeat === 'boolean'
      );
    case 'text':
      return (
        hasOnlyKeys(value, ['kind', 'text']) &&
        typeof value.text === 'string' &&
        value.text.length > 0 &&
        utf8ByteLength(value.text) <= BROWSER_MAX_TEXT_BYTES
      );
    default:
      return false;
  }
}

export function parseBrowserStreamClientMessage(value: unknown): BrowserStreamClientMessage | null {
  if (!isRecord(value) || !isBrowserStreamClientMessageType(value.type)) return null;
  if (!isExecutorId(value.executorId) || !isValidBrowserId(value.tabId)) return null;
  const { executorId, tabId } = value;
  switch (value.type) {
    case 'browser-watch':
      return hasOnlyKeys(value, ['type', 'executorId', 'runtimeId', 'tabId', 'watchId']) && isValidBrowserId(value.watchId) &&
        isNullableIdentifier(value.runtimeId ?? null)
        ? { type: value.type, executorId, runtimeId: (value.runtimeId ?? null) as string | null, tabId, watchId: value.watchId }
        : null;
    case 'browser-unwatch':
      return hasOnlyKeys(value, ['type', 'executorId', 'tabId', 'watchId']) && isValidBrowserId(value.watchId)
        ? { type: value.type, executorId, tabId, watchId: value.watchId }
        : null;
    case 'browser-input':
      return hasOnlyKeys(value, ['type', 'executorId', 'runtimeId', 'tabId', 'event']) &&
        isNullableIdentifier(value.runtimeId ?? null) &&
        isValidBrowserInputEvent(value.event)
        ? {
            type: value.type,
            executorId,
            runtimeId: (value.runtimeId ?? null) as string | null,
            tabId,
            event: value.event,
          }
        : null;
    case 'browser-resize': {
      const viewport = parseViewport(value.viewport);
      return hasOnlyKeys(value, ['type', 'executorId', 'runtimeId', 'tabId', 'viewport', 'resizeId']) && isValidBrowserId(value.resizeId) &&
        isNullableIdentifier(value.runtimeId ?? null) &&
        viewport
        ? {
            type: value.type,
            executorId,
            runtimeId: (value.runtimeId ?? null) as string | null,
            tabId,
            resizeId: value.resizeId,
            viewport,
          }
        : null;
    }
  }
}

const FRAME_ACK_KEYS = ['type', 'executorId', 'runtimeId', 'tabId', 'watchId', 'seq'];
const FRAME_HEADER_KEYS = [...FRAME_ACK_KEYS, 'width', 'height', 'viewportWidth', 'viewportHeight'];
const MAX_PREVIEW_HEADER_BYTES = 4096;
const previewHeaderDecoder = new TextDecoder('utf-8', { fatal: true });

function hasFrameIdentity(
  value: Record<string, unknown>,
): value is Record<string, unknown> & BrowserFrameIdentity {
  return (
    isExecutorId(value.executorId) &&
    isValidBrowserId(value.runtimeId) &&
    isValidBrowserId(value.tabId) &&
    isValidBrowserId(value.watchId) &&
    isSafeNonNegativeInteger(value.seq)
  );
}

export function parseBrowserPreviewClientMessage(value: unknown): BrowserPreviewClientMessage | null {
  if (
    !isRecord(value) ||
    value.type !== 'browser-frame-ack' ||
    !hasOnlyKeys(value, FRAME_ACK_KEYS) ||
    !hasFrameIdentity(value)
  ) return null;
  const { executorId, runtimeId, tabId, watchId, seq } = value;
  return { type: value.type, executorId, runtimeId, tabId, watchId, seq };
}

export function parseBrowserPreviewServerMessage(input: unknown): BrowserPreviewServerMessage | null {
  const bytes = input instanceof ArrayBuffer ? new Uint8Array(input) : input;
  if (!(bytes instanceof Uint8Array) || bytes.byteLength < 4) return null;
  const headerLength = new DataView(bytes.buffer, bytes.byteOffset, 4).getUint32(0);
  if (!headerLength || headerLength > MAX_PREVIEW_HEADER_BYTES) return null;
  const jpegStart = 4 + headerLength;
  const jpegLength = bytes.byteLength - jpegStart;
  if (jpegLength < 1 || jpegLength > BROWSER_MAX_FRAME_JPEG_BYTES) return null;

  let header: unknown;
  try {
    header = JSON.parse(previewHeaderDecoder.decode(bytes.subarray(4, jpegStart)));
  } catch {
    return null;
  }
  if (
    !isRecord(header) ||
    header.type !== 'browser-frame' ||
    !hasOnlyKeys(header, FRAME_HEADER_KEYS) ||
    !hasFrameIdentity(header) ||
    !isSafeNonNegativeInteger(header.width) ||
    !isSafeNonNegativeInteger(header.height) ||
    !isNonNegativeFinite(header.viewportWidth) ||
    !isNonNegativeFinite(header.viewportHeight)
  ) return null;

  const jpeg = bytes.buffer instanceof ArrayBuffer
    ? new Uint8Array(bytes.buffer, bytes.byteOffset + jpegStart, jpegLength)
    : new Uint8Array(bytes.subarray(jpegStart));
  return {
    type: 'browser-frame',
    watchId: header.watchId,
    executorId: header.executorId,
    runtimeId: header.runtimeId,
    tabId: header.tabId,
    seq: header.seq,
    jpeg,
    width: header.width,
    height: header.height,
    viewportWidth: header.viewportWidth,
    viewportHeight: header.viewportHeight,
  };
}

export function parseBrowserStreamServerMessage(value: unknown): BrowserStreamServerMessage | null {
  if (!isRecord(value) || !isBrowserStreamServerMessageType(value.type)) return null;
  if (value.type === 'browser-error') return parseBrowserErrorMessage(value);
  if (!isExecutorId(value.executorId)) return null;
  const executorId = value.executorId;
  switch (value.type) {
    case 'browser-resize-result': {
      const { runtimeId, tabId, resizeId, ok, code, message, retryable } = value;
      if (!hasOnlyKeys(value, ['type', 'executorId', 'runtimeId', 'tabId', 'resizeId', 'ok', 'code', 'message', 'retryable']) ||
          !isNullableIdentifier(runtimeId) || !isValidBrowserId(tabId) || !isValidBrowserId(resizeId) ||
          typeof ok !== 'boolean' || typeof retryable !== 'boolean') return null;
      const result = { type: value.type, executorId, runtimeId, tabId, resizeId, ok, retryable } as const;
      if (ok) return code === null && message === null && !retryable ? { ...result, code, message } : null;
      return isValidBrowserId(code) && typeof message === 'string' && message.length > 0 && utf8ByteLength(message) <= BROWSER_MAX_TEXT_BYTES
        ? { ...result, code, message } : null;
    }
    case 'browser-tab-updated': {
      if (!hasOnlyKeys(value, ['type', 'executorId', 'runtimeId', 'tab'])) return null;
      const tab = parseBrowserTab(value.tab);
      return isValidBrowserId(value.runtimeId) && tab
        ? { type: value.type, executorId, runtimeId: value.runtimeId, tab }
        : null;
    }
    case 'browser-tab-closed':
      return hasOnlyKeys(value, ['type', 'executorId', 'runtimeId', 'tabId', 'reason']) &&
        isValidBrowserId(value.runtimeId) &&
        isValidBrowserId(value.tabId) &&
        CLOSE_REASONS.has(value.reason)
        ? {
            type: value.type,
            executorId,
            runtimeId: value.runtimeId,
            tabId: value.tabId,
            reason: value.reason as BrowserCloseReason,
          }
        : null;
    case 'browser-runtime-changed':
      return hasOnlyKeys(value, ['type', 'executorId']) ? { type: value.type, executorId } : null;
  }
}

function parseBrowserErrorMessage(value: Record<string, unknown>): BrowserStreamServerMessage | null {
  const executorId = value.executorId ?? null;
  return hasOnlyKeys(value, ['type', 'executorId', 'tabId', 'code', 'message']) &&
    (executorId === null || isExecutorId(executorId)) &&
    isNullableIdentifier(value.tabId ?? null) &&
    typeof value.code === 'string' &&
    value.code.length > 0 &&
    typeof value.message === 'string'
    ? {
        type: 'browser-error',
        executorId: executorId as string | null,
        tabId: (value.tabId ?? null) as string | null,
        code: value.code,
        message: value.message,
      }
    : null;
}
