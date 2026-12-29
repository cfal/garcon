import type { isCustomProviderSelectionAvailable } from '$lib/agents/provider-selection.js';
import { isSameAgentDestination } from './effective-agent-owner.js';
import type { chatCommandTarget } from '../composer/slash-commands.js';
import type { ChatSessionRecord } from '../sessions/chat-session-types.js';

export type SubmissionSelection = Parameters<typeof isCustomProviderSelectionAvailable>[1] & {
	executorId?: string | null;
	projectPath?: string;
	modelProtocol?: ChatSessionRecord['modelProtocol'];
};

export interface SubmissionCatalogGateInput {
	chat: Pick<ChatSessionRecord, 'status' | 'agentId' | 'executorId' | 'projectPath'> | null;
	selection: SubmissionSelection;
	commandTarget: ReturnType<typeof chatCommandTarget>;
	inheritsQueuedOwner: boolean;
	hasPendingHandoff: boolean;
	agentAvailable: boolean;
	executionPolicy: 'conversation' | 'literal' | null;
	executorHasSnapshot: boolean;
	catalogValidated: boolean;
}

export interface SubmissionReadinessInput extends SubmissionCatalogGateInput {
	caller: 'composer' | 'automatic-start';
	text: string;
	attachmentCount: number;
	transformPending: boolean;
	unsupportedAttachments: boolean;
	directAdmissionPending: boolean;
	restoringQueuedSettings: boolean;
	executorReady: boolean;
	providerAvailable: boolean;
}

function submissionSelectionSnapshot(
	selection: SubmissionSelection,
	fallbackProjectPath?: string,
): SubmissionSelection {
	return {
		agentId: selection.agentId ?? '',
		model: selection.model,
		apiProviderId: selection.apiProviderId,
		modelEndpointId: selection.modelEndpointId,
		modelProtocol: selection.modelProtocol,
		executorId: selection.executorId,
		projectPath: selection.projectPath ?? fallbackProjectPath,
	};
}

export function resolveSubmissionSelection(
	chat: ChatSessionRecord,
	displayed: SubmissionSelection | null,
	commandTarget: SubmissionReadinessInput['commandTarget'],
	startup?: SubmissionSelection,
): SubmissionSelection {
	const selection = chat.status === 'draft' && startup
		? startup
		: commandTarget === 'executor' || !displayed
			? chat
			: displayed;
	return submissionSelectionSnapshot(selection, chat.projectPath);
}

export function doesCatalogBlockSubmission(input: SubmissionCatalogGateInput): boolean {
	if (!input.chat || input.catalogValidated || input.commandTarget === 'controller' || skipsCatalogValidation(input)) return false;
	if (
		input.chat.status === 'draft' ||
		input.commandTarget !== null ||
		input.hasPendingHandoff ||
		input.executionPolicy !== 'conversation' ||
		!input.executorHasSnapshot ||
		!input.agentAvailable ||
		Boolean(input.selection.apiProviderId || input.selection.modelEndpointId)
	) return true;
	return !isSameAgentDestination({
		agentId: input.selection.agentId ?? '',
		executorId: input.selection.executorId,
		projectPath: input.selection.projectPath,
	}, input.chat);
}

function skipsCatalogValidation(input: SubmissionCatalogGateInput): boolean {
	return input.chat?.status === 'running' && input.commandTarget === null &&
		!input.hasPendingHandoff && input.inheritsQueuedOwner;
}

type BlockReason =
	| 'missing-chat'
	| 'admission-pending'
	| 'transform-pending'
	| 'unsupported-attachments'
	| 'command-unavailable'
	| 'restoring-settings'
	| 'catalog-loading'
	| 'agent-unavailable'
	| 'executor-unavailable'
	| 'provider-unavailable'
	| 'empty';

export type SubmissionReadiness = { kind: 'ready' } | { kind: 'blocked'; reason: BlockReason };

export function resolveSubmissionReadiness(input: SubmissionReadinessInput): SubmissionReadiness {
	if (!input.chat) return { kind: 'blocked', reason: 'missing-chat' };
	if (input.directAdmissionPending) return { kind: 'blocked', reason: 'admission-pending' };
	if (input.commandTarget === 'unavailable') return { kind: 'blocked', reason: 'command-unavailable' };
	if (input.commandTarget !== 'controller') {
		if (input.restoringQueuedSettings) return { kind: 'blocked', reason: 'restoring-settings' };
		if (!skipsCatalogValidation(input)) {
			if (!input.executorReady) return { kind: 'blocked', reason: 'executor-unavailable' };
			if (doesCatalogBlockSubmission(input)) return { kind: 'blocked', reason: 'catalog-loading' };
			if (!input.agentAvailable) return { kind: 'blocked', reason: 'agent-unavailable' };
			if (input.catalogValidated && !input.providerAvailable) return { kind: 'blocked', reason: 'provider-unavailable' };
		}
	}
	if (input.caller === 'composer') {
		if (input.transformPending) return { kind: 'blocked', reason: 'transform-pending' };
		if (input.unsupportedAttachments) return { kind: 'blocked', reason: 'unsupported-attachments' };
	}
	if (!input.text.trim() && !input.attachmentCount) return { kind: 'blocked', reason: 'empty' };
	return { kind: 'ready' };
}
