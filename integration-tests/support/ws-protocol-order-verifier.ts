import { terminalIdForMessage, type TerminalStreamServerMessage } from '../../contract/terminal.js';
import type { ChatMessagesMessage } from '../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../contract/ws-protocol.js';

const independentNotices = new Set(['inter-agent-message-outcome', 'chat-id-disclosure', 'agent-start-outcome', 'agent-resume-outcome']);
const detachingErrors = new Set(['terminal-unavailable', 'terminal-backpressure', 'terminal-auth-expired']);

function rememberView(viewsByChat: Map<string, Set<string>>, chatId: string, viewId: string): void {
  const views = viewsByChat.get(chatId) ?? new Set<string>();
  views.add(viewId);
  viewsByChat.set(chatId, views);
}

export class WsProtocolOrderVerifier {
  readonly #frontiers = new Map<string, Map<string, number>>();
  readonly #endedTurns = new Map<string, Set<string>>();
  readonly #deleted = new Set<string>();
  readonly #knownViews = new Map<string, Set<string>>();
  readonly #retiredViews = new Map<string, Set<string>>();
  readonly #closed = new Set<string>();
  readonly #takenOver = new Set<string>();
  #authExpired = false;

  constructor(private readonly controller: 'original' | 'rust' = 'rust') {}

  receive(frame: PrimaryWsServerMessage): void {
    switch (frame.type) {
      case 'chat-session-deleted':
        for (const viewId of this.#knownViews.get(frame.chatId) ?? []) {
          rememberView(this.#retiredViews, frame.chatId, viewId);
        }
        this.#knownViews.delete(frame.chatId);
        this.#deleted.add(frame.chatId);
        this.#frontiers.delete(frame.chatId);
        break;
      case 'chat-session-created':
        this.#recreateIfDeleted(frame.chatId);
        break;
      // Processing and list insertion can precede native session publication.
      case 'chat-processing-updated':
        if (frame.phase !== null) this.#recreateIfDeleted(frame.chatId);
        break;
      case 'chat-list-refresh-requested':
        if (frame.reason === 'chat-added' && frame.chatId !== null) this.#recreateIfDeleted(frame.chatId);
        break;
      case 'chat-transcript-replaced':
        rememberView(this.#retiredViews, frame.chatId, frame.previousTranscriptViewId);
        this.#knownViews.get(frame.chatId)?.delete(frame.previousTranscriptViewId);
        rememberView(this.#knownViews, frame.chatId, frame.transcriptViewId);
        this.#frontiers.delete(frame.chatId);
        this.#endedTurns.delete(frame.chatId);
        break;
      case 'chat-subscribed':
        rememberView(this.#knownViews, frame.chatId, frame.transcriptViewId);
        if (!frame.hasMore && !this.#deleted.has(frame.chatId)) {
          const views = this.#frontiers.get(frame.chatId);
          const last = views?.get(frame.transcriptViewId);
          // A newer replay sets a new observation boundary. Its reply and live fanout are not ordered.
          if (last !== undefined && frame.nextAfterOrdinal > last) views?.delete(frame.transcriptViewId);
        }
        break;
      case 'agent-run-finished':
      case 'agent-run-failed':
        if (frame.turnId) {
          const turns = this.#endedTurns.get(frame.chatId) ?? new Set<string>();
          if (turns.has(frame.turnId)) {
            // ADR-028 accepts a late launch failure only on the TypeScript reference.
            if (this.controller === 'original' && frame.type === 'agent-run-failed') break;
            this.#fail('duplicateTerminal', `${frame.type} repeated terminal for turn ${frame.turnId} in chat ${frame.chatId}`);
          }
          turns.add(frame.turnId);
          this.#endedTurns.set(frame.chatId, turns);
        }
        break;
      case 'chat-messages':
      case 'chat-transient-feed-mutation':
      case 'chat-title-updated':
      case 'chat-project-path-updated':
      case 'chat-activity-updated':
        if ('transcriptViewId' in frame && this.#retiredViews.get(frame.chatId)?.has(frame.transcriptViewId)) {
          this.#fail('retiredView', `${frame.type} targeted retired view ${frame.transcriptViewId} of chat ${frame.chatId}`);
        }
        if (this.#deleted.has(frame.chatId)) {
          this.#fail('deletion', `${frame.type} followed deletion of chat ${frame.chatId}`);
        }
        if ('transcriptViewId' in frame) rememberView(this.#knownViews, frame.chatId, frame.transcriptViewId);
        if (frame.type === 'chat-messages') this.#messages(frame);
        break;
      case 'terminal-attached':
      case 'terminal-error':
      case 'terminal-output':
      case 'terminal-output-fragment':
      case 'terminal-replay-batch':
      case 'terminal-replay-truncated':
      case 'terminal-status':
      case 'terminal-taken-over':
      case 'terminal-terminated':
        this.#terminal(frame);
        break;
    }
  }

  #recreateIfDeleted(chatId: string): void {
    if (this.#deleted.delete(chatId)) this.#endedTurns.delete(chatId);
  }

  #messages(frame: ChatMessagesMessage): void {
    const { chatId, transcriptViewId, firstOrdinal: first, lastOrdinal: last, messages, turnId } = frame;
    const scope = `chat ${chatId}, view ${transcriptViewId}`;
    let ordinal = first - 1;
    if (first > last || messages.some(row => {
      if (row.ordinal <= ordinal || row.ordinal > last) return true;
      ordinal = row.ordinal;
      return false;
    })) {
      this.#fail('transcriptGaps', `invalid transcript span ${first}..${last} for ${scope}`);
    }
    const standaloneNotice = turnId == null && messages.length === last - first + 1
      && messages.every((row, index) => row.ordinal === first + index
        && row.message.type === 'transcript-notice' && row.message.detail !== undefined
        && independentNotices.has(row.message.detail.type));
    if (turnId && this.#endedTurns.get(chatId)?.has(turnId)) {
      this.#fail('turnRows', `rows ${first}..${last} followed terminal for turn ${turnId} in ${scope}`);
    }
    const views = this.#frontiers.get(chatId) ?? new Map<string, number>();
    const previous = views.get(transcriptViewId);
    const replay = first === 1 && !standaloneNotice;
    if (!replay && previous !== undefined && first !== previous + 1) {
      this.#fail('transcriptGaps', `expected ordinal ${previous + 1}, received ${first}..${last} for ${scope}`);
    }
    views.set(transcriptViewId, last);
    this.#frontiers.set(chatId, views);
  }

  #terminal(frame: TerminalStreamServerMessage): void {
    if (this.#authExpired) this.#fail('terminalAuth', `${frame.type} followed terminal authentication expiry`);
    if (frame.type === 'terminal-error' && frame.code === 'terminal-auth-expired') this.#authExpired = true;
    const terminalId = terminalIdForMessage(frame);
    if (!terminalId) return;
    const attachment = JSON.stringify([terminalId, frame.attachmentId ?? null]);
    if (this.#closed.has(attachment)) {
      this.#fail('terminalClosure', `${frame.type} followed closure of attachment ${attachment}`);
    }
    if (this.#takenOver.has(attachment) && (frame.type === 'terminal-attached' || frame.type === 'terminal-replay-batch'
      || frame.type === 'terminal-replay-truncated' || frame.type.startsWith('terminal-output'))) {
      this.#fail('terminalTakeover', `${frame.type} followed takeover of attachment ${attachment}`);
    }
    if (frame.type === 'terminal-taken-over') this.#takenOver.add(attachment);
    if (frame.type === 'terminal-terminated' || (frame.type === 'terminal-error' && detachingErrors.has(frame.code))) {
      this.#closed.add(attachment);
    }
  }

  #fail(rule: string, detail: string): never {
    throw new Error(`WebSocket protocol order (${rule}): ${detail}`);
  }
}
