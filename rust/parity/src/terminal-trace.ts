import { parseTerminalStreamServerMessage, terminalIdForMessage, type TerminalOutputChunk } from '../../../common/terminal.js';
import type { TraceRecord } from './trace-sink.js';
import { isObject } from './wildcard.js';

interface Attachment {
  index: number;
  id: string | undefined;
  chunks: string[];
  sequenceBreaks: { expected: number; actual: number }[];
  lastSequence: number;
  byteCount: number;
  byteOffsets: Map<number, number>;
  outputs: number[];
  statuses: { index: number; byteOffset: number }[];
  keepFrames: boolean;
}

function append(attachment: Attachment, { sequence, data }: TerminalOutputChunk): void {
  const expected = attachment.lastSequence + 1;
  if (sequence !== expected) attachment.sequenceBreaks.push({ expected, actual: sequence });
  attachment.lastSequence = sequence;
  attachment.chunks.push(data);
  attachment.byteCount += Buffer.byteLength(data);
  attachment.byteOffsets.set(sequence, attachment.byteCount);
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
export function projectTerminalStreams(records: TraceRecord[]): TraceRecord[] {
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
        index, id: frame.attachmentId, lastSequence, byteCount: 0, chunks: [], sequenceBreaks: [],
        byteOffsets: new Map([[lastSequence, 0]]), outputs: [], statuses: [], keepFrames: false,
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
        const byteOffset = attachment.byteOffsets.get(frame.terminal.latestOutputSequence);
        if (byteOffset !== undefined) attachment.statuses.push({ index, byteOffset });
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

  if (!attachments.length) return records;
  const projected = new Map<number, TraceRecord | null>();
  for (const attachment of attachments) {
    if (attachment.keepFrames) continue;
    const { index, chunks, sequenceBreaks } = attachment;
    projected.set(index, withoutChunkSequence(records[index]!, { output: { data: chunks.join(''), sequenceBreaks } }));
    for (const index of attachment.outputs) projected.set(index, null);
    for (const { index, byteOffset } of attachment.statuses) {
      projected.set(index, withoutChunkSequence(records[index]!, { outputByteOffset: byteOffset }));
    }
  }
  return records.flatMap((record, index) => projected.has(index) ? projected.get(index) ?? [] : record);
}
