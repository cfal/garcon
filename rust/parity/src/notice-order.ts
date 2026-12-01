import { isObject, type Json } from './wildcard.js';

type Payload = Record<string, Json>;

// The original varies where these notices land relative to turn rows (ADR-033), not their relative order.
const independentNotices = new Set(['inter-agent-message-outcome', 'chat-id-disclosure', 'agent-start-outcome', 'agent-resume-outcome']);

function independentNotice(row: Json): boolean {
  return isObject(row) && isObject(row.message) && row.message.type === 'transcript-notice'
    && isObject(row.message.detail) && typeof row.message.detail.type === 'string' && independentNotices.has(row.message.detail.type);
}

// A notice that commits on its own arrives as a batch of notices without a turn.
export function isNoticeBatch(payload: Json): boolean {
  if (!isObject(payload)) return false;
  const { firstOrdinal: first, lastOrdinal: last, messages, turnId } = payload;
  return typeof first === 'number' && typeof last === 'number' && Number.isSafeInteger(first) && Number.isSafeInteger(last)
    && Array.isArray(messages) && turnId == null && messages.length > 0 && last - first + 1 === messages.length
    && messages.every((row, index) => independentNotice(row) && isObject(row) && row.ordinal === first + index);
}

export class NoticeRows {
  private readonly positions = new Map<Json, Set<number>>();

  project(payload: Payload): { rows?: Payload; notices?: Json[] } {
    const view = payload.transcriptViewId ?? null;
    if (isNoticeBatch(payload) && Array.isArray(payload.messages)) {
      const earlier = this.positions.get(view) ?? new Set<number>();
      const first = payload.firstOrdinal as number;
      const rows = payload.messages as Payload[];
      rows.forEach((_, index) => earlier.add(first + index));
      this.positions.set(view, earlier);
      return { notices: rows.map(row => row.message!) };
    }
    const { firstOrdinal: first, lastOrdinal: last, messages } = payload;
    if (typeof first !== 'number' || typeof last !== 'number' || !Number.isSafeInteger(first) || !Number.isSafeInteger(last)
      || !Array.isArray(messages)) return { rows: payload };
    const earlier = this.positions.get(view) ?? new Set<number>();
    // A replay from the first row carries the stored ordinals, so earlier notice positions no longer shift its rows.
    if (first === 1) earlier.clear();
    if (!earlier.size) return { rows: payload };
    const at = (ordinal: number) => ordinal - [...earlier].filter(position => position < ordinal).length;
    const rowAt = (row: Json): Json => isObject(row) && typeof row.ordinal === 'number' ? { ...row, ordinal: at(row.ordinal) } : row;
    return { rows: { ...payload, firstOrdinal: at(first), lastOrdinal: at(last), messages: messages.map(rowAt),
      ...(Array.isArray(payload.resendCandidates) ? { resendCandidates: payload.resendCandidates.map(rowAt) } : {}),
    } };
  }
}
