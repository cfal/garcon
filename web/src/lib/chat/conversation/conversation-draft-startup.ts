import type { SessionControllerDeps } from './conversation-session-controller-types.js';
import type { ConversationSubmissionOutcome } from './conversation-submission-outcome.js';

type DraftStartupDeps = Pick<SessionControllerDeps, 'sessions' | 'agentState' | 'modelCatalog'>;

export function activateDraftStartup(
	deps: DraftStartupDeps,
	chatId: string,
	projectPath: string,
	submit: (chatId: string, text: string, images: File[]) => Promise<ConversationSubmissionOutcome>,
): void {
	const startup = deps.sessions.startupByChatId[chatId];
	if (!startup) return;
	deps.agentState.executorId = startup.executorId ?? 'local';
	deps.agentState.projectPath = projectPath;
	deps.agentState.setAgentId(startup.agentId as Parameters<typeof deps.agentState.setAgentId>[0]);
	const modelValue = deps.modelCatalog.selectionValueFor(
		startup.agentId,
		startup.model,
		startup.modelEndpointId,
	);
	deps.agentState.setModelSelection({
		model: modelValue,
		apiProviderId: startup.apiProviderId ?? null,
		modelEndpointId: startup.modelEndpointId ?? null,
		modelProtocol: startup.modelProtocol ?? null,
	});
	deps.agentState.permissionMode = startup.permissionMode;
	deps.agentState.thinkingMode = startup.thinkingMode;
	deps.agentState.setAgentSettings(startup.agentSettings);
	if (startup.firstMessage?.trim() || (startup.initialImages?.length ?? 0) > 0) {
		const startupText = startup.firstMessage;
		const startupImages = startup.initialImages ?? [];
		const startupChatId = chatId;
		queueMicrotask(() => {
			if (!deps.sessions.byId[startupChatId]) return;
			void submit(startupChatId, startupText, startupImages);
		});
	}
}
