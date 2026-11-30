import { isObject, type Json } from './wildcard.js';

type Payload = Record<string, Json>;

function independentNotice(row: Json): boolean {
  return isObject(row) && isObject(row.message) && row.message.type === 'transcript-notice'
    && isObject(row.message.detail) && row.message.detail.type === 'inter-agent-message-outcome';
}

export class NoticeRows {
  private readonly positions = new Map<Json, Set<number>>();

  project(payload: Payload): { rows?: Payload; notices?: Json[] } {
    const { firstOrdinal: first, lastOrdinal: last, messages, turnId } = payload;
    if (typeof first !== 'number' || typeof last !== 'number' || !Number.isSafeInteger(first) || !Number.isSafeInteger(last)
      || !Array.isArray(messages)) return { rows: payload };
    const view = payload.transcriptViewId ?? null;
    const earlier = this.positions.get(view) ?? new Set<number>();
    if (first === 1 && earlier.size) earlier.clear();
    if (turnId == null && messages.length > 0 && last - first + 1 === messages.length
      && messages.every((row, index) => independentNotice(row) && isObject(row) && row.ordinal === first + index)) {
      messages.forEach((_, index) => earlier.add(first + index));
      this.positions.set(view, earlier);
      return { notices: messages.map(row => (row as Payload).message!) };
    }
    if (!earlier.size) return { rows: payload };
    const at = (ordinal: number) => ordinal - [...earlier].filter(position => position < ordinal).length;
    const rowAt = (row: Json): Json => isObject(row) && typeof row.ordinal === 'number' ? { ...row, ordinal: at(row.ordinal) } : row;
    return { rows: { ...payload, firstOrdinal: at(first), lastOrdinal: at(last), messages: messages.map(rowAt),
      ...(Array.isArray(payload.resendCandidates) ? { resendCandidates: payload.resendCandidates.map(rowAt) } : {}),
    } };
  }
}
