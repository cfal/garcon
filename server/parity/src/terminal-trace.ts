import { parseTerminalStreamServerMessage, terminalIdForMessage, type TerminalOutputChunk } from '../../../common/terminal.js';
import type { TraceRecord } from './trace-sink.js';
import { fixtureAliasReplacer } from './trace-literals.js';
import { isTraceStringDigest } from './trace-string-digest.js';
import { traceGroup } from './trace-unstable.js';
import { isObject, type Json } from './wildcard.js';

interface Attachment {
  index: number;
  id: string | undefined;
  chunks: string[];
  sequenceBreaks: { expected: number; actual: number }[];
  lastSequence: number;
  textLength: number;
  textOffsets: Map<number, number>;
  outputs: number[];
  statuses: { index: number; textOffset: number }[];
  keepFrames: boolean;
}

function append(attachment: Attachment, { sequence, data }: TerminalOutputChunk): void {
  const expected = attachment.lastSequence + 1;
  if (sequence !== expected) attachment.sequenceBreaks.push({ expected, actual: sequence });
  attachment.lastSequence = sequence;
  attachment.chunks.push(data);
  attachment.textLength += data.length;
  attachment.textOffsets.set(sequence, attachment.textLength);
}

function withoutChunkSequence(record: TraceRecord, fields: { outputByteOffset: number } | { output: { data: string; sequenceBreaks: Attachment['sequenceBreaks'] } }): TraceRecord {
  const frame = record.value;
  if (!isObject(frame) || !isObject(frame.terminal)) return record;
  const { latestOutputSequence: _latestOutputSequence, ...terminal } = frame.terminal;
  if ('output' in fields) {
    const { replay: _replay, ...attached } = frame;
    return { ...record, value: { ...attached, terminal, output: fields.output } };
  }
  return { ...record, value: { ...frame, terminal: { ...terminal, ...fields } } };
}

// Coalesces only plain output on the same terminal attachment. Fragmented
// delivery keeps its wire frames, including any ordinary output around it.
export function terminalStreamProjections(records: TraceRecord[]): ReadonlyMap<number, TraceRecord | null> {
  const active = new Map<string, Attachment>();
  const attachments: Attachment[] = [];
  for (const [index, { stream, test, socket, value }] of records.entries()) {
    if (stream !== 'broadcasts' || !isObject(value) || typeof value.type !== 'string' || !value.type.startsWith('terminal-')) continue;
    const frame = parseTerminalStreamServerMessage(value);
    if (!frame) continue;
    const terminalId = terminalIdForMessage(frame);
    if (!terminalId) continue;
    const key = JSON.stringify([test, socket ?? 1, terminalId]);
    if (frame.type === 'terminal-attached') {
      const first = frame.replay[0];
      const lastSequence = first ? first.sequence - 1 : frame.terminal.latestOutputSequence;
      const attachment: Attachment = {
        index, id: frame.attachmentId, lastSequence, textLength: 0, chunks: [], sequenceBreaks: [],
        textOffsets: new Map([[lastSequence, 0]]), outputs: [], statuses: [], keepFrames: false,
      };
      for (const chunk of frame.replay) append(attachment, chunk);
      const expected = frame.terminal.latestOutputSequence;
      if (attachment.lastSequence !== expected) attachment.sequenceBreaks.push({ expected, actual: attachment.lastSequence });
      if (Array.isArray(value.replay) && value.replay.some(chunk => isObject(chunk) && Object.keys(chunk).length !== 2)) {
        attachment.keepFrames = true;
      }
      active.set(key, attachment);
      attachments.push(attachment);
      continue;
    }
    const attachment = active.get(key);
    if (!attachment || attachment.id !== frame.attachmentId) continue;
    switch (frame.type) {
      case 'terminal-output':
        if (Object.keys(value).length !== (frame.attachmentId === undefined ? 4 : 5)) attachment.keepFrames = true;
        attachment.outputs.push(index);
        append(attachment, frame);
        break;
      case 'terminal-status': {
        const textOffset = attachment.textOffsets.get(frame.terminal.latestOutputSequence);
        if (textOffset !== undefined) attachment.statuses.push({ index, textOffset });
        if (frame.terminal.attachmentStatus === 'detached') active.delete(key);
        break;
      }
      case 'terminal-terminated':
      case 'terminal-taken-over':
        active.delete(key);
        break;
      case 'terminal-replay-batch':
      case 'terminal-output-fragment':
        attachment.keepFrames = true;
        break;
    }
  }

  const projected = new Map<number, TraceRecord | null>();
  for (const attachment of attachments) {
    if (attachment.keepFrames) continue;
    const { index, chunks, sequenceBreaks } = attachment;
    const attached = records[index]!;
    const replace = fixtureAliasReplacer(attached.fixtureAliases);
    const data = chunks.join('');
    projected.set(index, withoutChunkSequence(attached, { output: { data: replace(data), sequenceBreaks } }));
    for (const index of attachment.outputs) projected.set(index, null);
    for (const { index, textOffset } of attachment.statuses) {
      projected.set(index, withoutChunkSequence(records[index]!, { outputByteOffset: Buffer.byteLength(replace(data.slice(0, textOffset))) }));
    }
  }
  return projected;
}

// The stored order is diagnostic for coalesced output. Gate its attachment
// boundary here, and let the broadcast payload gate the bytes and sequence breaks.
export function comparableTerminalOrder(order: Json, broadcasts: Json | undefined, representative?: Json): Json {
  if (!isObject(order) || !isObject(order.terminal) || !isObject(broadcasts)) return order;
  const attaches = broadcasts[traceGroup(null, 'terminal-attached')];
  if (!isObject(attaches)) return order;
  const reference = isObject(representative) && isObject(representative.terminal) ? representative.terminal : {};
  const terminal = { ...order.terminal };
  for (const [socket, scopes] of Object.entries(order.terminal)) {
    const frames = attaches[socket];
    if (!isObject(scopes) || !Array.isArray(frames)) continue;
    const streams = new Map<string, boolean>();
    for (const frame of frames) {
      if (!isObject(frame) || !isObject(frame.terminal) || typeof frame.terminal.terminalId !== 'string') continue;
      const scope = JSON.stringify([frame.terminal.terminalId, frame.attachmentId ?? null]);
      const output = frame.output;
      streams.set(scope, !streams.has(scope) && isObject(output) && (typeof output.data === 'string' || isTraceStringDigest(output.data))
        && Array.isArray(output.sequenceBreaks) && output.sequenceBreaks.length === 0);
    }
    const projected = { ...scopes };
    for (const [scope, events] of Object.entries(scopes)) {
      if (!streams.get(scope) || !Array.isArray(events) ||
        events.filter(event => isObject(event) && event.type === 'terminal-attached').length !== 1) continue;
      const original = reference[socket];
      if (isObject(original) && Array.isArray(original[scope])) {
        projected[scope] = original[scope];
        continue;
      }
      let attached = false;
      projected[scope] = events.flatMap(event => {
        if (isObject(event) && event.type === 'terminal-attached') {
          attached = true;
          return [{ ...event, detail: [] }];
        }
        return attached && isObject(event) && event.type === 'terminal-output' ? [] : [event];
      });
    }
    terminal[socket] = projected;
  }
  return { ...order, terminal };
}
