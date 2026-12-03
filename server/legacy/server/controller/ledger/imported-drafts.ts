import {
  isToolUseMessage,
  type ChatMessage,
} from '../../../../../common/chat-types.js';
import {
  extractGarconCommands,
  parseGarconMessage,
} from '../../../../../common/garcon-commands.js';
import { GARCON_ELEMENT_PREFIX } from '../../../../../common/garcon-command-envelope.js';
import { EventLoopSteps } from '@garcon/server-agent-common/shared/event-loop';
import {
  isCarryoverMigrationQuarantineNoticeDetail,
  isPreambleApplicationNoticeDetail,
  isPublicationGapNoticeDetail,
} from '../../../../../common/transcript-notice-details.js';
import {
  chatIdDisclosureNoticeContent,
  CHAT_ID_DISCOVERY_NOTICE_TITLE,
  parseChatIdDisclosure,
} from '../../../../../common/chat-id-discovery.js';
import type { JsonObject } from '../../../../../common/json.js';
import {
  chatIdRequestNoticeDraft,
  agentActionRequestNoticeDraft,
  interAgentSendRequestNoticeDraft,
  ticketCommandRequestNoticeDraft,
} from './garcon-command-request.js';
import type { LedgerRowDraft, LedgerAgentCommandOutcomeDetail, LedgerTicketCommandOutcomeDetail, LedgerCommandRejectionInputDetail } from './contracts.js';
import { garconCommandRejectionNotice, parseGarconCommandRejection } from '../../../../../common/garcon-command-rejection.js';
import { ticketCommandOutcome, parseGarconTicketResult } from '../../../../../common/garcon-ticket-result.js';
import { ticketCommandNoticeText } from '../../../../../common/ticket-command-notice.js';
import { agentCommandOutcomeContent, agentCommandOutcomeTitle, parseGarconCommandResult } from '../../../../../common/garcon-command-results.js';
import type { PreambleHistoryEvidence } from './preamble-history.js';

export interface ImportedRow {
  readonly message: ChatMessage;
  readonly providerMeta: JsonObject | null;
  readonly preambleApplication?: PreambleHistoryEvidence;
}

// Turns provider-supplied history into ledger drafts. Adoption, reload, and native fork all
// read a provider's own record and must agree on what it becomes, so they share this mapping.
// A whole history converts in bounded steps, continuing those of the operation that read it.
export async function importedDrafts(
  rows: Iterable<ImportedRow>,
  now: () => string,
  steps = new EventLoopSteps('transcript-import-conversion'),
): Promise<LedgerRowDraft[]> {
  const drafts: LedgerRowDraft[] = [];
  await steps.forEach(rows, ({ message, providerMeta, preambleApplication }) => {
    drafts.push(...importedDraftFor(message, providerMeta, now, preambleApplication));
  });
  return drafts;
}

// Turns conversation carried over from an earlier agent into frozen drafts. No provider ever
// held these rows, so they carry no provider identity, but their originating input IDs survive
// so a resend fold can still recognize them.
export function frozenDrafts(
  messages: readonly ChatMessage[],
  now: () => string = () => new Date().toISOString(),
): LedgerRowDraft[] {
  return messages.flatMap((message) => frozenDraftFor(message, now));
}

// Permission lifecycle is reconstructed from its own durable rows, never from imported history.
function importedDraftFor(
  original: ChatMessage,
  providerMeta: JsonObject | null,
  now: () => string,
  preambleApplication?: PreambleHistoryEvidence,
): LedgerRowDraft[] {
  const at = original.timestamp || now();
  if (original.type === 'user-message' && original.metadata?.contentMode === 'literal') {
    return importedUserInputDrafts(original, providerMeta, at);
  }
  if (original.type === 'user-message' && preambleApplication) {
    return importedUserInputDrafts(original, providerMeta, at, preambleApplication);
  }
  // Only content containing a Garcon element can carry a command, result, message, or
  // disclosure, and most messages have none, so the element parsers run only after this check.
  const markup = (original.type === 'user-message' || original.type === 'assistant-message')
    && original.content.includes(GARCON_ELEMENT_PREFIX);
  const commandTransform = markup ? extractGarconCommands(original) : null;
  if (commandTransform) {
    return [
      ...(commandTransform.message
        ? [{ kind: 'provider-row' as const, at, message: commandTransform.message, providerMeta }]
        : []),
      ...commandTransform.commands.map((command) => {
        switch (command.type) {
          case 'ticket':
            return ticketCommandRequestNoticeDraft(at, command);
          case 'start-agent':
          case 'resume-agent':
          case 'stop-agent':
          case 'schedule':
            return agentActionRequestNoticeDraft(at, command);
          case 'get-chat-id':
            return chatIdRequestNoticeDraft(at);
          case 'send-message':
            return interAgentSendRequestNoticeDraft(at, {
              recipients: command.recipients,
              hideSender: command.hideSender,
              body: command.body,
            });
        }
      }),
    ];
  }
  if (markup && original.type === 'user-message') {
    const rejection = parseGarconCommandRejection(original.content);
    if (rejection) {
      return rejection.issues.map((issue) => ({ kind: 'notice', at,
        message: garconCommandRejectionNotice(issue),
        detail: { type: 'garcon-command-rejection-input', title: 'Agent command' } satisfies LedgerCommandRejectionInputDetail,
        providerMeta: null }));
    }
    const ticketResult = parseGarconTicketResult(original.content);
    if (ticketResult) {
      const outcome = ticketCommandOutcome(ticketResult);
      return [{ kind: 'notice', at, message: ticketCommandNoticeText(outcome),
        detail: { ...outcome, nativeResultInput: true } satisfies LedgerTicketCommandOutcomeDetail,
        providerMeta: null }];
    }
    const result = parseGarconCommandResult(original.content);
    if (result) {
      return [{ kind: 'notice', at, message: agentCommandOutcomeContent(result),
        detail: { ...result, title: agentCommandOutcomeTitle(result), nativeResultInput: true } satisfies LedgerAgentCommandOutcomeDetail, providerMeta: null }];
    }
    const received = parseGarconMessage(original.content);
    if (received) {
      return [{
        kind: 'notice',
        at: original.timestamp || now(),
        message: received.body,
        detail: {
          type: 'inter-agent-message-received',
          fromChatId: received.fromChatId,
          title: received.fromChatId === null
            ? 'Inter-agent message'
            : `Message from chat ${received.fromChatId}`,
        },
        providerMeta: null,
      }];
    }
    const disclosedChatId = parseChatIdDisclosure(original.content);
    if (disclosedChatId) {
      return [{
        kind: 'notice',
        at: original.timestamp || now(),
        message: chatIdDisclosureNoticeContent(disclosedChatId),
        detail: { type: 'chat-id-disclosure', title: CHAT_ID_DISCOVERY_NOTICE_TITLE },
        providerMeta: null,
      }];
    }
  }
  if (original.type === 'permission-request'
      || original.type === 'permission-resolved'
      || original.type === 'permission-cancelled'
      || original.type === 'permission-expired') return [];
  if (original.type === 'user-message') {
    return importedUserInputDrafts(original, providerMeta, at);
  }
  return [{ kind: 'provider-row', at, message: original, providerMeta }];
}

function importedUserInputDrafts(
  message: Extract<ChatMessage, { type: 'user-message' }>,
  providerMeta: JsonObject | null,
  at: string,
  preambleApplication?: PreambleHistoryEvidence,
): LedgerRowDraft[] {
  return [
    ...(preambleApplication
      ? [{
          kind: 'notice' as const,
          at,
          message: 'Preambles applied',
          detail: {
            type: 'preamble-application' as const,
            preambles: preambleApplication.preambles.map((preamble) => ({ ...preamble })),
          },
          providerMeta: null,
        }]
      : []),
    {
      kind: 'user-input',
      at,
      detail: {
        clientMessageId: message.metadata?.contentMode === 'literal'
          ? message.metadata.clientMessageId || null
          : null,
        message,
        attachments: (message.images ?? []).map((image) => ({
          kind: 'image' as const,
          data: image.data,
          name: image.name || null,
          mimeType: image.mimeType ?? 'application/octet-stream',
        })),
        steer: false,
        preambleBoundary: preambleApplication?.boundary ?? null,
        preamblePrefixReceipt: preambleApplication?.receipt ?? null,
      },
      providerMeta,
    },
  ];
}

function frozenDraftFor(message: ChatMessage, now: () => string): LedgerRowDraft[] {
  const at = message.timestamp || now();
  if (isToolUseMessage(message)) {
    return [{ kind: 'provider-row', at, message, providerMeta: null }];
  }

  switch (message.type) {
    case 'user-message':
      return [{
        kind: 'user-input',
        at,
        detail: {
          clientMessageId: message.metadata?.upstreamRequestId ?? null,
          message,
          attachments: (message.images ?? []).map((image) => ({
            kind: 'image',
            data: image.data,
            name: image.name || null,
            mimeType: image.mimeType ?? 'application/octet-stream',
          })),
          steer: false,
          preambleBoundary: null,
          preamblePrefixReceipt: null,
        },
        providerMeta: null,
      }];
    case 'assistant-message':
    case 'command-output':
    case 'command-result':
    case 'thinking':
    case 'tool-result':
    case 'error':
    case 'compaction':
      return [{ kind: 'provider-row', at, message, providerMeta: null }];
    case 'cli-row':
      return [];
    case 'agent-switch':
      return [{
        kind: 'agent-switch',
        at,
        detail: {
          fromAgentId: message.fromAgentId,
          ...(message.fromExecutorId ? { fromExecutorId: message.fromExecutorId } : {}),
          ...(message.toExecutorId ? { toExecutorId: message.toExecutorId } : {}),
          toAgentId: message.toAgentId,
          fromModel: message.fromModel ?? null,
          toModel: message.toModel ?? null,
        },
        providerMeta: null,
      }];
    case 'transcript-notice':
      if (isPublicationGapNoticeDetail(message.detail)) {
        return [{
          kind: 'notice',
          at,
          message: message.content,
          detail: { type: message.detail.type, ...(message.title ? { title: message.title } : {}) },
          providerMeta: null,
        }];
      }
      if (
        !isCarryoverMigrationQuarantineNoticeDetail(message.detail)
        && !isPreambleApplicationNoticeDetail(message.detail)
      ) return [];
      if (isPreambleApplicationNoticeDetail(message.detail)) {
        return [{
          kind: 'notice',
          at,
          message: message.content,
          detail: {
            type: message.detail.type,
            preambles: message.detail.preambles.map((preamble) => ({ ...preamble })),
          },
          providerMeta: null,
        }];
      }
      return [{
        kind: 'notice',
        at,
        message: message.content,
        detail: {
          type: message.detail.type,
          artifactId: message.detail.artifactId,
          errorCode: message.detail.errorCode,
        },
        providerMeta: null,
      }];
    case 'permission-request':
    case 'permission-resolved':
    case 'permission-cancelled':
    case 'permission-expired':
      return [];
  }
}
