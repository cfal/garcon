import { type ScriptEffect, isScriptEffect } from './script-effect.js';
import { str } from './chat-message-coercion.js';
import { isRecord } from './json.js';
import type { DenialCause } from './script-permissions.js';

export type { ScriptEffect } from './script-effect.js';
export type ScriptResultStatus = 'ok' | 'error' | 'unknown';
type ScriptReturnKind = 'silent' | 'value' | 'none' | 'historical';

export interface ScriptResultContent {
  readonly type: 'garcon-script-result';
  readonly requestViewId: string;
  readonly requestOrdinal: number;
  readonly status: ScriptResultStatus;
  readonly returnKind: ScriptReturnKind;
  readonly effectCount: number;
  readonly effects?: readonly ScriptEffect[];
  readonly message?: string;
  readonly code?: string;
  readonly line?: number;
  readonly denialCause?: DenialCause;
  readonly executorId?: string;
}

const REQUEST_VIEW_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const SCRIPT_TOKEN = /^[!-~]{1,128}$/;
const DENIAL_CAUSES = new Set<string>(['executor-limit', 'turn-profile', 'rule']);
const RESULT_FIELDS = new Set([
  'type', 'requestViewId', 'requestOrdinal', 'status', 'returnKind', 'effectCount',
  'code', 'line', 'denialCause', 'executorId', 'effects', 'message',
]);

export function parseGarconScriptResultContent(value: unknown): ScriptResultContent | null {
  if (!isRecord(value) || value.type !== 'garcon-script-result') return null;
  if (!Object.keys(value).every((key) => RESULT_FIELDS.has(key))) return null;
  const { requestViewId, requestOrdinal, status, returnKind, effectCount } = value;
  if (typeof requestViewId !== 'string' || !REQUEST_VIEW_ID.test(requestViewId) ||
    typeof requestOrdinal !== 'number' || !Number.isSafeInteger(requestOrdinal) || requestOrdinal < 1 ||
    (status !== 'ok' && status !== 'error' && status !== 'unknown') ||
    (returnKind !== 'silent' && returnKind !== 'value' && returnKind !== 'none' && returnKind !== 'historical') ||
    typeof effectCount !== 'number' || !Number.isInteger(effectCount) || effectCount < 0 || effectCount > 0xffffffff) {
    return null;
  }
  const content: {
    type: 'garcon-script-result';
    requestViewId: string;
    requestOrdinal: number;
    status: ScriptResultStatus;
    returnKind: ScriptReturnKind;
    effectCount: number;
    effects?: ScriptEffect[];
    message?: string;
    code?: string;
    line?: number;
    denialCause?: DenialCause;
    executorId?: string;
  } = { type: 'garcon-script-result', requestViewId, requestOrdinal, status, returnKind, effectCount };
  if (Object.hasOwn(value, 'message')) {
    if (status === 'ok' || typeof value.message !== 'string' || !value.message || new TextEncoder().encode(value.message).length > 1024) return null;
    content.message = value.message;
  }
  const effects = value.effects;
  if (Array.isArray(effects) && effects.length === effectCount && effects.length <= 64 && effects.every(isScriptEffect)) {
    content.effects = effects;
  }
  if (Object.hasOwn(value, 'code')) {
    if (typeof value.code !== 'string' || !SCRIPT_TOKEN.test(value.code)) return null;
    content.code = value.code;
  }
  if (Object.hasOwn(value, 'line')) {
    if (typeof value.line !== 'number' || !Number.isInteger(value.line) || value.line < 1 || value.line > 0xffffffff) return null;
    content.line = value.line;
  }
  if (Object.hasOwn(value, 'denialCause')) {
    if (typeof value.denialCause !== 'string' || !DENIAL_CAUSES.has(value.denialCause)) return null;
    content.denialCause = value.denialCause as DenialCause;
  }
  if (Object.hasOwn(value, 'executorId')) {
    if (typeof value.executorId !== 'string' || !SCRIPT_TOKEN.test(value.executorId)) return null;
    content.executorId = value.executorId;
  }
  if (status === 'ok' && (content.code !== undefined || content.line !== undefined || content.denialCause !== undefined)) return null;
  if (content.denialCause !== undefined && status !== 'error') return null;
  return content;
}

const SCRIPT_TOOL_ID = /^[!-~]{15,128}$/;

export function isScriptToolId(value: unknown): value is string {
  return typeof value === 'string' && value.startsWith('garcon-script:') && SCRIPT_TOOL_ID.test(value);
}

export interface ToolTextPart extends Record<string, unknown> {
  type: 'text';
  text: string;
}

export function isTextPart(part: unknown): part is ToolTextPart {
  return isRecord(part) && part.type === 'text' && typeof part.text === 'string';
}

function toolResultTextPart(block: unknown): ToolTextPart | null {
  const part = isRecord(block) && block.type === 'content' ? block.content : block;
  return isTextPart(part) ? part : null;
}

function parsePrimaryTextItems(refs: unknown, items: unknown): number[] | undefined {
  if (!Array.isArray(refs) || !Array.isArray(items) || !refs.length || refs.length > items.length) return undefined;
  let previous = -1;
  const indices: number[] = [];
  for (const index of refs) {
    if (!Number.isSafeInteger(index) || index <= previous || index >= items.length
      || toolResultTextPart(items[index]) === null) return undefined;
    indices.push(index);
    previous = index;
  }
  return indices;
}

export class ToolResultMessage {
  readonly type = 'tool-result' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public content: Record<string, unknown>,
    public isError: boolean,
    public primaryTextItems?: readonly number[],
  ) {}

  static fromData(data: Record<string, unknown>): ToolResultMessage {
    const content = (data.content ?? {}) as Record<string, unknown>;
    return new ToolResultMessage(str(data.timestamp), str(data.toolId), content, Boolean(data.isError),
      parsePrimaryTextItems(data.primaryTextItems, content.items));
  }

  static parseFromData(data: Record<string, unknown>): ToolResultMessage | null {
    const message = ToolResultMessage.fromData(data);
    const content = data.content;
    if (isRecord(content) && content.type === 'garcon-script-result') {
      const parsed = parseGarconScriptResultContent(content);
      if (!parsed || !isScriptToolId(message.toolId) || data.isError !== (parsed.status === 'error')) return null;
    }
    return message;
  }
}
