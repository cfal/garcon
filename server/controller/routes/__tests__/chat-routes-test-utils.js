import { CommandLedger } from '../../commands/command-ledger.js';
import { QueuedAgentHandoffs } from '../../agents/queued-agent-handoff.js';
import { ChatCommandService } from '../../commands/chat-command-service.js';
import { createForkedChat } from '../../chats/fork-chat.js';
import { ChatListProjector } from '../../chats/chat-list-projector.js';
import { inspectProjectDirectory } from '../../__tests__/project-inspector.ts';
import { controllerSafetyDependencies } from '../../__tests__/safety-dependencies.js';
import { BashToolUseMessage, PermissionRequestMessage } from '../../../../common/chat-types.js';

export function createRouteCommandLedger() {
  return new CommandLedger();
}

export function createRouteChatListProjector({ registry, settings, metadata, agents }) {
  const processing = {
    phase(chatId) {
      const session = registry.getChat(chatId);
      return session && agents.isAgentSessionRunning(session.agentId, session.agentSessionId)
        ? 'running'
        : null;
    },
  };
  return new ChatListProjector({
    registry,
    settings,
    metadata: { getRunOutcome: () => null, ...metadata },
    processing,
    transientFeeds: { hasPendingUserAction: () => false },
    canReloadFromNativeHistory: () => false,
  });
}

export function createRouteCommandService({
  registry,
  queue,
  settings,
  metadata,
  agents,
	commandLedger,
	handoffs,
	chatListProjector,
  createForkedChat: createForkedChatOverride,
  ownership,
  transientFeeds,
}) {
  const transcripts = {
    currentView: () => null,
    highWatermark: () => ({ viewId: 'view-1', ordinal: 0 }),
    rowsThrough: async () => [],
    seedChat: async () => ({ viewId: 'view-2' }),
    deleteChat: () => undefined,
  };
  /** @satisfies {Pick<import('../../chats/chat-transient-feed.js').ChatTransientFeedStore, 'validateAction'>} */
  const defaultTransientFeeds = {
    validateAction: ({ permissionOccurrenceId, runId }) => ({
      permissionOccurrenceId,
      runId,
      transcript: { transcriptViewId: 'view-1', afterOrdinal: 0 },
      displayOrder: 0,
      message: new PermissionRequestMessage(
        '2026-11-02T00:00:00.000Z',
        permissionOccurrenceId,
        new BashToolUseMessage('2026-11-02T00:00:00.000Z', 'tool-test', 'pwd'),
      ),
    }),
  };
  const chatMutationLock = controllerSafetyDependencies().chatMutationLock;
  return new ChatCommandService({
    chatMutationLock,
    queuedHandoffs: new QueuedAgentHandoffs({
      chats: registry, execution: queue, handoffs: handoffs ?? {}, chatMutationLock,
      currentTranscriptViewId: async () => 'view-1', isExecutorReady: () => true, isExecutorConfigured: () => true, onExecutorReady: () => undefined,
    }),
    inspectProject: inspectProjectDirectory,
    chats: registry,
    queue,
    transcripts,
    settings,
    recentTitleIcons: {
      getRecentIcons: () => [],
    },
    metadata,
    agents,
    ledger: commandLedger,
    transientFeeds: transientFeeds ?? defaultTransientFeeds,
    preambles: { snapshot: () => ({ revision: 0, preambles: [] }) },
	handoffs: handoffs ?? {
		resolveTarget: async ({ handoff }) => ({
			agentId: handoff.target.agentId,
			model: handoff.target.model,
			apiProviderId: handoff.target.apiProviderId ?? null,
			modelEndpointId: handoff.target.modelEndpointId ?? null,
			modelProtocol: handoff.target.modelProtocol ?? null,
			permissionMode: handoff.target.permissionMode ?? 'default',
			thinkingMode: handoff.target.thinkingMode ?? 'none',
			agentSettings: handoff.target.agentSettings ?? {
				ownerId: handoff.target.agentId,
				schemaVersion: 1,
				values: {},
			},
		}),
		createPreparation: () => ({
			prepare: async () => undefined,
			compensate: async () => undefined,
		}),
		cancelPreparation: () => false,
		seedContinuationLedger: async ({ sourceChatId, targetChatId }) => {
			const watermark = transcripts.highWatermark(sourceChatId);
			await transcripts.seedChat(targetChatId, [], 1);
			return watermark;
		},
		deleteContinuationLedger: (chatId) => transcripts.deleteChat(chatId),
	},
    fileMentions: { resolve: async (command) => command },
    ownership: ownership ?? {
      delete: async (chatId) => {
        if (!registry.getChat(chatId)) return false;
        registry.removeChat(chatId);
        return true;
      },
    },
	chatListProjector: chatListProjector ?? {
		buildOne: async (chatId) => {
			const session = registry.getChat(chatId);
			if (!session) return null;
			return {
				id: chatId,
				agentId: session.agentId,
				model: session.model ?? null,
				permissionMode: session.permissionMode ?? 'default',
				thinkingMode: session.thinkingMode ?? 'none',
				agentSettings: session.agentSettingsById?.[session.agentId] ?? {
					ownerId: session.agentId,
					schemaVersion: 1,
					values: {},
				},
				title: 'Chat',
				projectPath: session.projectPath,
				orderGroup: 'normal',
				tags: session.tags ?? [],
				activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
				preview: { lastMessage: '' },
				isPinned: false,
				isArchived: false,
				isActive: false,
				isUnread: false,
			};
		},
	},
    createForkedChat: createForkedChatOverride ?? createForkedChat,
    transcripts,
  });
}
