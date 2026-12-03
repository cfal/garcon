import { parseAgentTurnReceipt } from '../../../../../common/agent-turn-receipt.ts';
import { parseChatExecutionControlState } from '../../../../../common/chat-execution-control.ts';
import { parseChatId } from '../../../../../common/chat-id.ts';
import { parseChatListResponse } from '../../../../../common/chat-list.ts';
import { parseChatLineage } from '../../../../../common/chat-parentage.ts';

export function hasLifecycleResult(value: {
  accepted?: Record<string, unknown>; response?: Record<string, unknown>;
  delivery?: string; titleUpdate?: { status: string; error?: unknown }; turnReceipt?: unknown;
}): boolean {
  try {
    const accepted = value.accepted ?? value.response;
    if (!accepted || parseChatId(accepted.chatId) !== accepted.chatId) return false;
    if (accepted.parentChatId != null && parseChatId(accepted.parentChatId) !== accepted.parentChatId) return false;
    if (accepted.lineage != null && parseChatLineage(accepted.lineage) === null) return false;
    if (accepted.chat != null) parseChatListResponse({ sessions: [accepted.chat], total: 1, lastSelectedChatId: null });
    if (accepted.status !== 'accepted' && accepted.status !== 'duplicate') return false;
    if (value.titleUpdate && value.titleUpdate.status !== 'not-requested'
      && (value.titleUpdate.status !== 'failed' || !(value.titleUpdate.error instanceof Error))) return false;
    if (value.turnReceipt) parseAgentTurnReceipt(value.turnReceipt);
    if (value.delivery !== undefined && value.delivery !== 'new-turn' && value.delivery !== 'steer') return false;
    return accepted.outcome === undefined || (['interrupt-requested', 'already-idle', 'failed'].includes(String(accepted.outcome))
      && parseChatExecutionControlState(accepted.control) !== null);
  } catch {
    return false;
  }
}
