import type { TicketMutationReceipt } from './garcon-ticket-result.js';
import { isRecord } from './json.js';

type Receipt = {
  readonly chatId: string;
  readonly status: 'delivered' | 'queued' | 'rejected' | 'unknown';
  readonly reason?: string;
};

export type ScriptEffect = {
  readonly callIndex: number;
  readonly status: 'accepted' | 'rejected' | 'preamble-rejected' | 'partial' | 'unknown';
} & (
  | { kind: 'start_chat' | 'start_child_chat'; chatId?: string; turnId?: string; ref?: string }
  | { kind: 'resume_chat' | 'resume_child_chat'; chatId: string; turnId?: string }
  | { kind: 'stop_chat' | 'stop_child_chat' | 'delete_child_chat'; chatId: string }
  | { kind: 'send_message'; recipients: readonly Receipt[] }
  | { kind: 'workspace'; operation: string; runId?: string; targetId?: string }
  | { kind: 'ticket_write'; operation?: string; idempotency_key?: string; receipt?: TicketMutationReceipt }
);

export function isScriptEffect(value: unknown): value is ScriptEffect {
  if (!isRecord(value) || typeof value.callIndex !== 'number' || !Number.isInteger(value.callIndex) ||
    value.callIndex < 0 || value.callIndex >= 64 || typeof value.status !== 'string' ||
    !['accepted', 'rejected', 'preamble-rejected', 'partial', 'unknown'].includes(value.status)) return false;
  return typeof value.kind === 'string' && [
    'start_chat', 'start_child_chat', 'resume_chat', 'resume_child_chat', 'stop_chat', 'stop_child_chat',
    'delete_child_chat', 'send_message', 'workspace', 'ticket_write',
  ].includes(value.kind);
}
