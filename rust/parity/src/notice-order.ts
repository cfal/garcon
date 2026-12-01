import { isObject, type Json } from './wildcard.js';

type Payload = Record<string, Json>;
type NoticeWindow = { first: number; closed: boolean; assistant?: number; hidden?: number };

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
  private readonly windows = new Map<Json, NoticeWindow>();

  project(payload: Payload): { rows?: Payload; notices?: Json[]; anchors?: Json[] } {
    const view = payload.transcriptViewId ?? null;
    const earlier = this.positions.get(view) ?? new Set<number>();
    const at = (ordinal: number) => ordinal - [...earlier].filter(position => position < ordinal).length;
    if (isNoticeBatch(payload) && Array.isArray(payload.messages)) {
      const rows = payload.messages as Payload[];
      const window = this.windows.get(view);
      const anchors = rows.map(row => {
        const ordinal = row.ordinal as number;
        const message = row.message as Payload;
        const detail = message.detail as Payload;
        const request = detail.requestOrdinal;
        // Child outcomes name the request row. Inter-agent delivery can
        // come from a private command with no visible assistant message.
        const recentCommand = detail.type === 'inter-agent-message-outcome'
          ? Math.max(window?.assistant ?? 0, window?.hidden ?? 0) || undefined : window?.assistant;
        const trigger = typeof request === 'number'
          ? window && request >= window.first && request < ordinal ? at(request) : undefined
          : recentCommand;
        return trigger === undefined ? ['fixed', ordinal] : ['turn', trigger];
      });
      rows.forEach(row => earlier.add(row.ordinal as number));
      this.positions.set(view, earlier);
      return { notices: rows.map(row => row.message!), anchors };
    }
    const { firstOrdinal: first, lastOrdinal: last, messages } = payload;
    if (typeof first !== 'number' || typeof last !== 'number' || !Number.isSafeInteger(first) || !Number.isSafeInteger(last)
      || !Array.isArray(messages)) return { rows: payload };
    const previous = this.windows.get(view);
    // A replay begins a new observation of the same view, not a new ordinal
    // space. Previously observed notice offsets still apply to replayed rows.
    const window: NoticeWindow = !previous || previous.closed || first === 1 ? { first, closed: false } : previous;
    for (const row of messages) {
      if (isObject(row) && typeof row.ordinal === 'number' && isObject(row.message)
        && row.message.type === 'assistant-message') window.assistant = at(last);
    }
    if (messages.length === 0) {
      if (typeof payload.turnId === 'string') window.closed = true;
      else window.hidden = at(last);
    }
    this.windows.set(view, window);
    if (!earlier.size) return { rows: payload };
    const rowAt = (row: Json): Json => isObject(row) && typeof row.ordinal === 'number' ? { ...row, ordinal: at(row.ordinal) } : row;
    return { rows: { ...payload, firstOrdinal: at(first), lastOrdinal: at(last), messages: messages.map(rowAt),
      ...(Array.isArray(payload.resendCandidates) ? { resendCandidates: payload.resendCandidates.map(rowAt) } : {}),
    } };
  }
}
