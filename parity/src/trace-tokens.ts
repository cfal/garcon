import { createHash } from 'node:crypto';
import { orderFreeFrame } from './chat-order.js';
import { firstDifference, isObject, type Json } from './wildcard.js';

type Path = (string | number)[];
type Token = { start: number; end: number; kind: string; identity: string; core?: string };
export type TokenAnchor = { path: Path; slot: number; kind: string; sameCoreAs?: number };

const fields = ['broadcasts', 'replyPayloads', 'chatOrder'] as const;
const reservedAlias = /\{\{token\d+\}\}/g;
const uuid = /(?<![\da-f])([\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12})(?![\da-f])/dgi;
const hex = /(?<![\w/+\-])([\da-f]{16,})(?![\w/+\-])/dgi;
const fixtureHex = /(?<!\w)(?:[A-Z][A-Z0-9]*_)+([\da-fA-F]{8}|[\da-fA-F]{16,})(?!\w)/dg;
const scriptedHex = /(?<!\w)(?:GARCON_)?SCRIPTED_[\da-zA-Z_]+_([\da-fA-F]{32})(?!\w)/dg;
const providerHex = /^[a-z][\da-z_-]*_([\da-fA-F]{6})(?:_[a-z][\da-z-]*)?$/d;
const session = /(?<![\da-zA-Z])ses_([\da-zA-Z]{26})(?![\da-zA-Z])/dg;
const providerMessage = /(?<![\da-zA-Z])msg_([\da-zA-Z]{26})(?![\da-zA-Z])/dg;
const task = /(?:\btask |\bID: |\/tasks\/)([\da-f]{8}|[bs][\da-z]{8})\b/dg;
const childTask = /(?:\bagentId: |\bto: '|\/tasks\/)a([\da-f]{16})(?!\w)/dgi;
const bareChildTask = /^a([\da-f]{16})$/dgi;
const scheduledTask = /^([\da-f]{8})(?= \u2014 \d)/dg;
const temp = /(?:\/claude-attachments-|[-/_]garcon-[\w-]+?-)([\da-zA-Z]{6})(?=(?:-project)?[\/._\s"']|$)/dg;
const base64 = /(?<![\w/+=\-])([\da-zA-Z+/]+={0,2})(?![\w/+=\-])/dg;
const image = /^data:[^;,]+;base64,([\da-zA-Z+/]+={0,2})$/d;
const minTextBase64Length = 28;
const contractFields = new Set([
  'type', 'status', 'phase', 'activityStatus', 'outcome', 'intent', 'code', 'errorCode', 'reason', 'kind',
  'revision', 'version', 'firstOrdinal', 'lastOrdinal', 'ordinal', 'transientRevision', 'rows', 'sequence',
  'processStatus', 'attachmentStatus', 'chat', 'chatId', 'turnId', 'transcriptViewId', 'previousTranscriptViewId',
]);

function binaryIdentity(value: string): string | undefined {
  const bytes = Buffer.from(value, 'base64');
  const canonical = bytes.toString('base64');
  if ((value.endsWith('=') ? canonical : canonical.replace(/=+$/, '')) !== value) return;
  return createHash('sha256').update(`${value.length}:`).update(value).digest('hex');
}

const tokenShapeKind = (kind: string) => kind.split('/')[0]!;
const binaryShape = (value: string) => `${value.length}:${value.match(/=+$/)?.[0].length ?? 0}`;
const isShortBinary = (kind: string) => kind.startsWith('binary:') && Number(kind.split(':')[1]) < minTextBase64Length;
const isImageData = (path: Path) => path.at(-1) === 'data' && path.at(-3) === 'images';
const caseClass = (value: string) => /[a-f]/.test(value) ? /[A-F]/.test(value) ? 'mixed' : 'lower'
  : /[A-F]/.test(value) ? 'upper' : 'neutral';

function matchesKind(expected: string, actual: string): boolean {
  return expected === actual || tokenShapeKind(expected) === tokenShapeKind(actual)
    && (expected.endsWith('/neutral') || actual.endsWith('/neutral'));
}

function tokens(text: string, path: Path, anchoredImageData?: ReadonlySet<string>): Token[] {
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
    const shape = category === 'binary' ? binaryShape(value)
      : category === 'task' && value.length === 9 ? `${value[0]}9` : value.length;
    const kind = `${category}:${shape}`;
    if (category === 'uuid' || category === 'hex') {
      out.push({ start, end, kind: `${kind}/${caseClass(value)}`, identity: `${kind}:${identity}`, core: `${kind}:${value.toLowerCase()}` });
    } else out.push({ start, end, kind, identity: `${kind}:${identity}` });
  };
  if (isImageData(path)) {
    const match = image.exec(text);
    if (match) add(match, 'binary', binaryIdentity);
    return out;
  }
  for (const [pattern, kind] of [[uuid, 'uuid'], [session, 'session'], [providerMessage, 'message'], [task, 'task'],
    [scheduledTask, 'task'], [temp, 'temp'], [fixtureHex, 'hex'], [scriptedHex, 'hex'], [childTask, 'hex'], [bareChildTask, 'hex']] as const) {
    for (const match of text.matchAll(pattern)) add(match, kind);
  }
  if (field === 'apiProviderId' || field === 'modelEndpointId') {
    const match = providerHex.exec(text);
    if (match) add(match, 'hex');
  }
  if (field === 'taskId' || field === 'backgroundTaskId' || field === 'id') {
    const match = /^([\da-f]{8}|[bs][\da-z]{8})$/d.exec(text);
    if (match) add(match, 'task');
  }
  for (const match of text.matchAll(base64)) {
    const value = match[1]!;
    if (value.length >= minTextBase64Length && (value.endsWith('=') || /\d/.test(value) && /[a-z]/.test(value)
      && /[A-Z]/.test(value) && !/^[\da-f]+$/i.test(value))) add(match, 'binary', binaryIdentity);
    else if (value.length < minTextBase64Length && anchoredImageData?.size) {
      add(match, 'binary', value => {
        const identity = binaryIdentity(value);
        return identity !== undefined && anchoredImageData.has(`binary:${binaryShape(value)}:${identity}`) ? identity : undefined;
      });
    }
  }
  for (const match of text.matchAll(hex)) add(match, 'hex');
  return out.sort((a, b) => a.start - b.start);
}

function skeleton(value: string, slots: Token[]): string[] {
  let last = 0;
  const pieces = [];
  for (const slot of slots) {
    pieces.push(value.slice(last, slot.start), tokenShapeKind(slot.kind));
    last = slot.end;
  }
  pieces.push(value.slice(last));
  return pieces;
}

function templateTokens(text: string, path: Path, anchors: readonly TokenAnchor[]): Token[] {
  const slots = tokens(text, path);
  for (const match of text.matchAll(/(?<!\\)\{\{token(\d+)\}\}/g)) {
    const identity = match[1]!;
    const anchor = anchors[Number(identity) - 1];
    if (anchor) slots.push({ start: match.index, end: match.index + match[0].length, kind: anchor.kind, identity: `alias:${identity}` });
  }
  return slots.sort((a, b) => a.start - b.start);
}

function tokenShape(value: Json, path: Path, anchors: readonly TokenAnchor[]): Json {
  if (typeof value === 'string') {
    const slots = templateTokens(value, path, anchors);
    if (!slots.length) return value;
    return skeleton(value, slots).map((part, i) => i % 2 ? `{{kind:${part}}}` : part).join('');
  }
  if (Array.isArray(value)) return value.map((item, index) => tokenShape(item, [...path, index], anchors));
  if (isObject(value)) return Object.fromEntries(Object.entries(value).map(([key, child]) => [key, tokenShape(child, [...path, key], anchors)]));
  return value;
}

function freeGroup(group: string): boolean {
  try {
    const identity: unknown = JSON.parse(group);
    return Array.isArray(identity) && typeof identity[1] === 'string' && orderFreeFrame(identity[1]);
  } catch { return false; }
}

// This is only a lookup for anchors. The ordinary comparer still pairs full
// payloads after aliases bind, and no ambiguous peer can supply an anchor.
export function alignTokenView(reference: Record<string, Json>, candidate: Record<string, Json>,
  anchors: readonly TokenAnchor[] = []): Record<string, Json> {
  if (!isObject(reference.broadcasts) || !isObject(candidate.broadcasts)) return candidate;
  const broadcasts = { ...candidate.broadcasts };
  for (const [group, expected] of Object.entries(reference.broadcasts)) {
    const received = candidate.broadcasts[group];
    if (!isObject(expected) || !isObject(received) || !freeGroup(group)) continue;
    const sockets = { ...received };
    for (const [socket, frames] of Object.entries(expected)) {
      const peers = received[socket];
      if (!Array.isArray(frames) || !Array.isArray(peers)) continue;
      const path = ['broadcasts', group, socket];
      const shaped = peers.map((frame, index) => tokenShape(frame, [...path, index], anchors));
      const choices = frames.map((frame, index) => {
        const shape = tokenShape(frame, [...path, index], anchors);
        return shaped.flatMap((peer, peerIndex) => firstDifference(shape, peer) ? [] : [peerIndex]);
      });
      const claims = new Map<number, number>();
      for (const indices of choices) for (const index of indices) claims.set(index, (claims.get(index) ?? 0) + 1);
      sockets[socket] = choices.map(indices => indices.length === 1 && claims.get(indices[0]!) === 1 ? peers[indices[0]!]! : null);
    }
    broadcasts[group] = sockets;
  }
  return { ...candidate, broadcasts };
}

export function storedTokenAnchors(view: Record<string, Json>, learned: readonly TokenAnchor[]): TokenAnchor[] | undefined {
  const usable = alignTokenView(view, view, learned);
  const found = new Map<number, TokenAnchor>();
  function visit(value: Json, path: Path): void {
    if (typeof value === 'string') {
      for (const [slot, token] of templateTokens(value, path, learned).entries()) {
        if (!token.identity.startsWith('alias:')) continue;
        if (isShortBinary(token.kind) && !isImageData(path)) continue;
        const alias = Number(token.identity.slice('alias:'.length));
        if (!found.has(alias)) found.set(alias, { ...learned[alias - 1]!, path, slot });
      }
    } else if (Array.isArray(value)) value.forEach((child, index) => visit(child, [...path, index]));
    else if (isObject(value)) for (const key of Object.keys(value).sort()) visit(value[key]!, [...path, key]);
  }
  for (const field of fields) if (usable[field] !== undefined) visit(usable[field], [field]);
  if (learned.some((_, index) => !found.has(index + 1))) return;
  return learned.map((_, index) => found.get(index + 1)!);
}

function rewrite(value: Json, aliases: ReadonlyMap<string, number>, path: Path, anchoredImageData: ReadonlySet<string>): Json {
  if (typeof value === 'string') {
    const chunks = [];
    let last = 0;
    for (const token of tokens(value, path, anchoredImageData)) {
      const alias = aliases.get(token.identity);
      if (alias === undefined) continue;
      chunks.push(value.slice(last, token.start).replace(reservedAlias, '\\$&'), `{{token${alias}}}`);
      last = token.end;
    }
    return chunks.join('') + value.slice(last).replace(reservedAlias, '\\$&');
  }
  if (Array.isArray(value)) return value.map((item, index) => rewrite(item, aliases, [...path, index], anchoredImageData));
  if (isObject(value)) return Object.fromEntries(Object.entries(value).map(([key, item]) =>
    [key, rewrite(item, aliases, [...path, key], anchoredImageData)]));
  return value;
}

function rewriteStreams(trace: Record<string, Json>, aliases: ReadonlyMap<string, number>): Record<string, Json> {
  const result = { ...trace };
  const anchoredImageData = new Set([...aliases.keys()].filter(isShortBinary));
  for (const field of fields) if (trace[field] !== undefined) result[field] = rewrite(trace[field], aliases, [field], anchoredImageData);
  return result;
}

export function learnTraceTokens(raw: readonly Record<string, Json>[], views: readonly Record<string, Json>[]) {
  const mappings = views.map(() => new Map<string, number>());
  const cores = views.map(() => new Map<string, number>());
  const anchors: TokenAnchor[] = [];
  const neutralRuns = new Set<number>();
  function visit(values: Json[], path: Path): void {
    const first = values[0];
    if (typeof first === 'string' && values.every(value => typeof value === 'string')) {
      if (values.every(value => value === first)) return;
      const slots = values.map(value => tokens(value, path));
      const pattern = JSON.stringify(skeleton(first, slots[0]!));
      if (slots.some((tokens, index) => JSON.stringify(skeleton(values[index]!, tokens)) !== pattern)) return;
      for (const [slot, token] of slots[0]!.entries()) {
        const peers = slots.map(series => series[slot]!);
        const identities = peers.map(peer => peer.identity);
        if (identities.every(identity => identity === token.identity)) continue;
        const bound = identities.map((identity, run) => mappings[run]!.get(identity));
        if (bound.every(alias => alias !== undefined)) continue;
        const kind = peers.find(peer => !peer.kind.endsWith('/neutral'))?.kind ?? token.kind;
        if (!peers.every(peer => matchesKind(kind, peer.kind))) continue;
        const links = peers.map((peer, run) => peer.core === undefined ? undefined : cores[run]!.get(peer.core));
        const sameCoreAs = links[0];
        if (links.some(link => link !== sameCoreAs)) continue;
        if (bound.some((alias, run) => alias !== undefined
          && (alias !== sameCoreAs || !peers[run]!.kind.endsWith('/neutral')))) continue;
        const alias = anchors.push({ path, slot, kind, ...(sameCoreAs === undefined ? {} : { sameCoreAs }) });
        identities.forEach((identity, run) => {
          if (bound[run] !== undefined) neutralRuns.add(run);
          else mappings[run]!.set(identity, alias);
        });
        if (sameCoreAs === undefined) peers.forEach((peer, run) => {
          if (peer.core !== undefined) cores[run]!.set(peer.core, alias);
        });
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
  return { anchors, neutralRuns, traces: anchors.length ? raw.map((trace, run) => rewriteStreams(trace, mappings[run]!)) : raw };
}

export function readTokenAnchors(value: Json | undefined): TokenAnchor[] {
  if (!Array.isArray(value)) return [];
  const anchors: TokenAnchor[] = [];
  for (const anchor of value) {
    if (!isObject(anchor) || !Array.isArray(anchor.path) || typeof anchor.slot !== 'number' || typeof anchor.kind !== 'string') return [];
    if (!anchor.path.every(part => typeof part === 'string' || typeof part === 'number')) return [];
    const { sameCoreAs } = anchor;
    if (sameCoreAs !== undefined && (typeof sameCoreAs !== 'number' || !Number.isSafeInteger(sameCoreAs)
      || sameCoreAs < 1 || sameCoreAs > anchors.length)) return [];
    anchors.push({ path: anchor.path, slot: anchor.slot, kind: anchor.kind, ...(sameCoreAs === undefined ? {} : { sameCoreAs }) });
  }
  return anchors;
}

export function applyTraceTokens(raw: Record<string, Json>, view: Record<string, Json>, anchors: readonly TokenAnchor[]) {
  const aliases = new Map<string, number>();
  const cores = new Map<string, number>();
  const neutralAliases = new Map<number, number>();
  for (const [index, anchor] of anchors.entries()) {
    const path = anchor.path;
    let value: Json | undefined = view;
    for (const part of path) {
      value = typeof part === 'number' && Array.isArray(value) ? value[part]
        : typeof part === 'string' && isObject(value) && Object.hasOwn(value, part) ? value[part] : undefined;
    }
    if (typeof value !== 'string') continue;
    const token = tokens(value, path)[anchor.slot];
    if (!token || !matchesKind(anchor.kind, token.kind) || isShortBinary(anchor.kind) && !isImageData(path)) continue;
    if (token.core === undefined ? anchor.sameCoreAs !== undefined : cores.get(token.core) !== anchor.sameCoreAs) continue;
    const bound = aliases.get(token.identity);
    if (bound !== undefined) {
      // A digit-only spelling has no case; the witnessed occurrences are the same value.
      if (token.kind.endsWith('/neutral') && bound === anchor.sameCoreAs) neutralAliases.set(index + 1, bound);
      continue;
    }
    aliases.set(token.identity, index + 1);
    if (token.core !== undefined && anchor.sameCoreAs === undefined) cores.set(token.core, index + 1);
  }
  return { trace: rewriteStreams(raw, aliases), neutralAliases };
}

export function collapseNeutralAliases(expected: Record<string, Json>, aliases: ReadonlyMap<number, number>): Record<string, Json> {
  if (!aliases.size) return expected;
  function visit(value: Json): Json {
    if (typeof value === 'string') return value.replace(/(?<!\\)\{\{token(\d+)\}\}/g, (whole, index: string) => {
      const alias = aliases.get(Number(index));
      return alias === undefined ? whole : `{{token${alias}}}`;
    });
    if (Array.isArray(value)) return value.map(visit);
    if (isObject(value)) return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, visit(item)]));
    return value;
  }
  const result = { ...expected };
  for (const field of fields) if (expected[field] !== undefined) result[field] = visit(expected[field]);
  return result;
}
