import { createHash } from 'node:crypto';
import { isObject, type Json } from './wildcard.js';

type Path = (string | number)[];
type Token = { start: number; end: number; kind: string; identity: string };
export type TokenAnchor = { path: Path; slot: number; kind: string };

const fields = ['broadcasts', 'replyPayloads', 'chatOrder'] as const;
const reservedAlias = /\{\{token\d+\}\}/g;
const uuid = /(?<![\da-f])([\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12})(?![\da-f])/dgi;
const hex = /(?<![\da-f])([\da-f]{16,})(?![\da-f])/dgi;
const session = /\bses_([\da-zA-Z]{26})\b/dg;
const task = /(?:\btask |\bID: |\/tasks\/)([\da-f]{8}|[bs][\da-z]{8})\b/dg;
const scheduledTask = /^([\da-f]{8})(?= \u2014 \d)/dg;
const temp = /(?:\/claude-attachments-|[-/]garcon-[\w-]+?-)([\da-zA-Z]{6})(?=(?:-project)?[\/.\s"']|$)/dg;
const base64 = /(?<![\w/+\-])([\w/+\-]{28,}={0,2})(?![\w/+\-])/dg;
const image = /^data:[^;,]+;base64,([\da-zA-Z+/]+={0,2})$/d;
const contractFields = new Set([
  'type', 'status', 'phase', 'activityStatus', 'outcome', 'intent', 'code', 'errorCode', 'reason', 'kind',
  'revision', 'version', 'firstOrdinal', 'lastOrdinal', 'ordinal', 'transientRevision', 'rows', 'sequence',
  'processStatus', 'attachmentStatus', 'chat', 'chatId', 'turnId', 'transcriptViewId', 'previousTranscriptViewId',
]);

function tokens(text: string, path: Path): Token[] {
  const field = path.at(-1);
  if (typeof field === 'string' && contractFields.has(field)) return [];
  if (path[0] === 'chatOrder' && (path[1] !== 'chat-title-updated' || field !== 'detail')) return [];
  const out: Token[] = [];
  const add = (match: RegExpExecArray, category: string, identify?: (value: string) => string | undefined) => {
    const range = match.indices?.[1];
    if (!range) return;
    const [start, end] = range;
    if (out.some(token => start < token.end && end > token.start)) return;
    const value = text.slice(start, end);
    const identity = identify ? identify(value) : value;
    if (identity === undefined) return;
    const shape = category === 'data' ? 'bytes' : category === 'task' && value.length === 9 ? `${value[0]}9` : value.length;
    out.push({ start, end, kind: `${category}:${shape}`, identity: `${category}:${identity}` });
  };
  if (field === 'data' && path.at(-3) === 'images') {
    const match = image.exec(text);
    if (match) {
      add(match, 'data', value => {
        const bytes = Buffer.from(value, 'base64');
        if (bytes.toString('base64').replace(/=+$/, '') !== value.replace(/=+$/, '')) return;
        return createHash('sha256').update(bytes).digest('hex');
      });
    }
  }
  for (const [pattern, kind] of [[uuid, 'uuid'], [session, 'session'], [task, 'task'],
    [scheduledTask, 'task'], [temp, 'temp'], [hex, 'hex']] as const) {
    for (const match of text.matchAll(pattern)) add(match, kind);
  }
  if (field === 'taskId' || field === 'backgroundTaskId' || field === 'id') {
    const match = /^([\da-f]{8}|[bs][\da-z]{8})$/d.exec(text);
    if (match) add(match, 'task');
  }
  for (const match of text.matchAll(base64)) {
    const value = match[1]!;
    if (/\d/.test(value) && /[a-z]/.test(value) && /[A-Z_+/=-]/.test(value)) add(match, 'base64');
  }
  return out.sort((a, b) => a.start - b.start);
}

function skeleton(value: string, slots: Token[]): string[] {
  let last = 0;
  const pieces = [];
  for (const slot of slots) {
    pieces.push(value.slice(last, slot.start), slot.kind);
    last = slot.end;
  }
  pieces.push(value.slice(last));
  return pieces;
}

function rewrite(value: Json, aliases: ReadonlyMap<string, number>, path: Path): Json {
  if (typeof value === 'string') {
    const chunks = [];
    let last = 0;
    for (const token of tokens(value, path)) {
      const alias = aliases.get(token.identity);
      if (alias === undefined) continue;
      chunks.push(value.slice(last, token.start).replace(reservedAlias, '\\$&'), `{{token${alias}}}`);
      last = token.end;
    }
    return chunks.join('') + value.slice(last).replace(reservedAlias, '\\$&');
  }
  if (Array.isArray(value)) return value.map((item, index) => rewrite(item, aliases, [...path, index]));
  if (isObject(value)) return Object.fromEntries(Object.entries(value).map(([key, item]) =>
    [key, rewrite(item, aliases, [...path, key])]));
  return value;
}

function rewriteStreams(trace: Record<string, Json>, aliases: ReadonlyMap<string, number>): Record<string, Json> {
  const result = { ...trace };
  for (const field of fields) if (trace[field] !== undefined) result[field] = rewrite(trace[field], aliases, [field]);
  return result;
}

export function learnTraceTokens(raw: readonly Record<string, Json>[], views: readonly Record<string, Json>[]) {
  const mappings = views.map(() => new Map<string, number>());
  const anchors: TokenAnchor[] = [];
  function visit(values: Json[], path: Path): void {
    const first = values[0];
    if (typeof first === 'string' && values.every(value => typeof value === 'string')) {
      if (values.every(value => value === first)) return;
      const slots = values.map(value => tokens(value, path));
      const pattern = JSON.stringify(skeleton(first, slots[0]!));
      if (slots.some((tokens, index) => JSON.stringify(skeleton(values[index]!, tokens)) !== pattern)) return;
      for (const [slot, token] of slots[0]!.entries()) {
        const identities = slots.map(series => series[slot]!.identity);
        if (identities.every(identity => identity === token.identity)) continue;
        if (identities.some((identity, run) => mappings[run]!.has(identity))) continue;
        const alias = anchors.push({ path, slot, kind: token.kind });
        identities.forEach((identity, run) => mappings[run]!.set(identity, alias));
      }
    } else if (Array.isArray(first) && values.every(Array.isArray)) {
      const length = Math.min(...values.map(value => value.length));
      for (let index = 0; index < length; index++) visit(values.map(value => value[index]!), [...path, index]);
    } else if (isObject(first) && values.every(value => isObject(value))) {
      for (const key of Object.keys(first).sort()) {
        if (values.every(value => Object.hasOwn(value, key))) visit(values.map(value => value[key]!), [...path, key]);
      }
    }
  }
  for (const field of fields) if (views.every(view => view[field] !== undefined)) {
    visit(views.map(view => view[field]!), [field]);
  }
  return { anchors, traces: anchors.length ? raw.map((trace, run) => rewriteStreams(trace, mappings[run]!)) : raw };
}

export function applyTraceTokens(raw: Record<string, Json>, view: Record<string, Json>, anchors: Json): Record<string, Json> {
  if (!Array.isArray(anchors)) return raw;
  const aliases = new Map<string, number>();
  for (const [index, anchor] of anchors.entries()) {
    if (!isObject(anchor) || !Array.isArray(anchor.path) || typeof anchor.slot !== 'number') continue;
    const path = anchor.path;
    if (!path.every(part => typeof part === 'string' || typeof part === 'number')) continue;
    let value: Json | undefined = view;
    for (const part of path) {
      value = typeof part === 'number' && Array.isArray(value) ? value[part]
        : typeof part === 'string' && isObject(value) && Object.hasOwn(value, part) ? value[part] : undefined;
    }
    if (typeof value !== 'string') continue;
    const token = tokens(value, path)[anchor.slot];
    if (token && token.kind === anchor.kind && !aliases.has(token.identity)) aliases.set(token.identity, index + 1);
  }
  return rewriteStreams(raw, aliases);
}
