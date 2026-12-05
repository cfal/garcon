import { isDeepStrictEqual } from 'node:util';
import { CHAT_RELOAD_PHASES } from '../../contract/ws-events.js';
import type { reloadCaptureRequest } from './scenario.js';
import { isObject, type Json } from './wildcard.js';

const progressPhases = new Set<string>(CHAT_RELOAD_PHASES);
const RAW_FRAME_LIMIT = 256;
type ReloadRequest = NonNullable<ReturnType<typeof reloadCaptureRequest>>;

export class ReloadCapture {
  readonly raw: { elapsedMs: number; frame: Json }[] = [];
  readonly retained: Json[] = [];
  rawCount = 0;
  terminal = false;
  lastPhase = 'none';
  problem?: string;

  constructor(readonly request: ReloadRequest) {}

  observe(frame: Json, elapsedMs: number) {
    this.rawCount += 1;
    if (this.rawCount > RAW_FRAME_LIMIT) {
      this.problem = `raw reload frame limit ${RAW_FRAME_LIMIT} exceeded`;
      return;
    }
    const previous = this.raw.at(-1)?.frame;
    this.raw.push({ elapsedMs, frame });

    if (isObject(frame) && frame.clientRequestId === this.request.clientRequestId && frame.chatId === this.request.chatId) {
      const terminal = frame.type === 'chat-reloaded' || (frame.type === 'client-request-error' && frame.requestType === 'chat-reload');
      if (terminal) {
        if (this.terminal) this.problem = 'duplicate reload terminal';
        this.terminal = true;
      } else if (frame.type === 'chat-reload-progress') {
        if (this.terminal) this.problem = 'reload progress after terminal';
        if (typeof frame.phase === 'string' && progressPhases.has(frame.phase)
          && typeof frame.rows === 'number' && Number.isSafeInteger(frame.rows) && frame.rows >= 0) {
          this.lastPhase = frame.phase;
          // The preceding captured frame, not the preceding phase or a normalized projection, must match.
          if (!this.terminal && isDeepStrictEqual(frame, previous)) return;
        }
      }
    }
    this.retained.push(frame);
  }
}
