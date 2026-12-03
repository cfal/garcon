import { AssistantMessage, BashToolUseMessage, UserMessage } from '../../../../../common/chat-types.ts';
import { transcriptViewId, type TranscriptCommitEvent } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { AttentionTracker } from '../../../../legacy/server/controller/notifications/attention-tracker.ts';

type Text = string | { repeat: string; count: number };
type Settings = {
  title?: Text;
  firstMessage?: string;
  projectPath?: string;
  agentId?: string;
  recipient?: string;
  policy?: 'literal' | 'conversation';
  enabled?: boolean;
  configured?: boolean;
  missing?: boolean;
};

type TurnEnded = { kind: 'finished' | 'failed' | 'interrupted'; turn?: string; text?: Text; code?: string };
type Action = (
  | { kind: 'input' | 'assistant' | 'failure'; text: Text; turn?: string; steer?: boolean }
  | TurnEnded
  | { kind: 'stop'; outcome: 'interrupt-requested' | 'already-idle' | 'failed'; turn?: string }
  | { kind: 'permission'; id: string; inert?: boolean }
  | { kind: 'cancelled'; id: string }
  | { kind: 'idle' | 'remove' | 'replace' }
) & { chat?: string };

function text(value: Text): string {
  return typeof value === 'string' ? value : value.repeat.repeat(value.count);
}

export function attention(settings: Settings, actions: Action[]) {
  type Deps = ConstructorParameters<typeof AttentionTracker>;
  let committed: Parameters<Deps[0]['onTranscriptCommitted']>[0] = () => {};
  let idle: Parameters<Deps[1]['onChatIdle']>[0] = () => {};
  let stopped: Parameters<Deps[1]['onSessionStopped']>[0] = () => {};
  let failed: Parameters<Deps[1]['onTurnFailed']>[0] = () => {};
  let removed: Parameters<NonNullable<Deps[3]['onChatRemoved']>>[0] = () => {};
  const sent: [string, string, string | undefined][] = [];
  // The production notifier has private state; these are the only members consumed.
  const notifier = {
    isConfigured: settings.configured ?? true,
    async send(recipient: string, html: string, mode?: 'HTML') {
      sent.push([recipient, html, mode]);
      return true;
    },
  } satisfies Pick<Deps[5], 'isConfigured' | 'send'>;
  new AttentionTracker(
    { onTranscriptCommitted: (listener) => { committed = listener; }, chatExecutionPolicy: () => settings.policy ?? 'conversation' },
    {
      onChatIdle: (listener) => { idle = listener; },
      onSessionStopped: (listener) => { stopped = listener; },
      onTurnFailed: (listener) => { failed = listener; },
    },
    {
      getUiSettings: () => ({ notifications: { telegram: { enabled: settings.enabled ?? true } } }),
      getChatName: () => settings.title === undefined ? null : text(settings.title),
    },
    {
      getChat: () => settings.missing ? null : { agentId: settings.agentId ?? 'claude', projectPath: settings.projectPath ?? '/home/user/repo' },
      onChatRemoved: (listener) => { removed = listener; },
    },
    { getChatMetadata: () => settings.firstMessage === undefined ? null : { firstMessage: settings.firstMessage } },
    notifier as Deps[5],
    { getRecipientChatId: () => settings.recipient ?? '99999' },
  );
  const viewId = transcriptViewId('view-1');
  const at = '2024-01-01T00:00:00Z';
  const base = { viewId, at, ordinal: 1, providerMeta: null };
  const commit = (event: TranscriptCommitEvent) => committed(event);
  for (const action of actions) {
    const chatId = action.chat ?? 'c1';
    switch (action.kind) {
      case 'input':
        commit({ type: 'rows', chatId, viewId, rows: [{ ...base, kind: 'user-input', detail: {
          clientMessageId: null, message: new UserMessage(at, text(action.text)), attachments: [], steer: action.steer ?? false,
        } }] });
        break;
      case 'assistant':
        commit({ type: 'rows', chatId, viewId, rows: [{ ...base, kind: 'provider-row', message: new AssistantMessage(at, text(action.text)) }] });
        break;
      case 'finished': case 'failed': case 'interrupted':
        commit({ type: 'run-ended', chatId, viewId, runId: action.turn ?? 'run-1',
          row: { ...base, kind: 'run-ended', outcome: action.kind, origin: 'provider',
            ...(action.code === undefined ? {} : { error: { code: action.code, ...(action.text === undefined ? {} : { message: text(action.text) }) } }),
          },
          finalResponse: action.kind === 'finished' && action.text !== undefined ? { type: 'text', text: text(action.text) } : null,
        });
        break;
      case 'permission':
        commit({ type: 'permission', chatId, viewId, runId: action.inert ? null : 'run-1',
          row: { ...base, kind: 'permission-requested', lifecycle: { kind: 'requested',
            permissionOccurrenceId: action.id, requestedTool: new BashToolUseMessage(at, 'tool-1', 'true'), options: [],
          } },
        });
        break;
      case 'cancelled':
        commit({ type: 'permission', chatId, viewId, runId: 'run-1',
          row: { ...base, kind: 'permission-cancelled', lifecycle: { kind: 'cancelled', permissionOccurrenceId: action.id, reason: null } },
        });
        break;
      case 'failure':
        failed(chatId, text(action.text), action.turn === undefined ? {} : { turnId: action.turn });
        break;
      case 'stop':
        stopped(chatId, action.outcome, 'stop', action.turn === undefined ? undefined : { turnId: action.turn });
        break;
      case 'idle': idle(chatId); break;
      case 'remove': removed(chatId); break;
      case 'replace':
        commit({ type: 'view-replaced', chatId, previousViewId: viewId,
          view: { viewId: transcriptViewId('view-2'), status: 'current', createdAt: at, contentStartOrdinal: 1 },
        });
        break;
    }
  }
  return sent;
}
