import type { isCustomProviderSelectionAvailable } from '$lib/agents/provider-selection.js';
import { isSameAgentDestination } from './effective-agent-owner.js';
import type { chatCommandTarget } from '../composer/slash-commands.js';
import type { ChatSessionRecord } from '../sessions/chat-session-types.js';

export type SubmissionSelection = Parameters<typeof isCustomProviderSelectionAvailable>[1] & {
	executorId?: string | null;
	projectPath?: string;
	modelProtocol?: ChatSessionRecord['modelProtocol'];
};

export interface SubmissionReadinessInput {
	caller: 'composer' | 'automatic-start';
	chat: Pick<ChatSessionRecord, 'status' | 'agentId' | 'executorId' | 'projectPath'> | null;
	selection: SubmissionSelection;
	text: string;
	attachmentCount: number;
	transformPending: boolean;
	unsupportedAttachments: boolean;
	directAdmissionPending: boolean;
	commandTarget: ReturnType<typeof chatCommandTarget>;
	restoringQueuedSettings: boolean;
	inheritsQueuedOwner: boolean;
	hasPendingHandoff: boolean;
	agentAvailable: boolean;
	executionPolicy: 'conversation' | 'literal' | null;
	executorReady: boolean;
	executorHasSnapshot: boolean;
	catalogValidated: boolean;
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

type SubmissionCatalogGateInput = Pick<
	SubmissionReadinessInput,
	| 'chat'
	| 'selection'
	| 'commandTarget'
	| 'inheritsQueuedOwner'
	| 'hasPendingHandoff'
	| 'agentAvailable'
	| 'executionPolicy'
	| 'executorHasSnapshot'
	| 'catalogValidated'
>;

function requiresValidatedCatalog(input: SubmissionCatalogGateInput): boolean {
	if (!input.chat) return false;
	const selection = submissionSelectionSnapshot(input.selection);
	const changesOwner = !input.inheritsQueuedOwner &&
		!isSameAgentDestination(
			{ agentId: selection.agentId ?? '', executorId: selection.executorId, projectPath: selection.projectPath },
			input.chat,
		);
	return input.chat.status === 'draft' ||
		input.commandTarget !== null ||
		input.hasPendingHandoff ||
		input.executionPolicy !== 'conversation' ||
		changesOwner ||
		Boolean(input.selection.apiProviderId || input.selection.modelEndpointId);
}

export function doesCatalogBlockSubmission(input: SubmissionCatalogGateInput): boolean {
	if (!input.chat || input.commandTarget === 'controller' || input.catalogValidated) return false;
	return !skipsCatalogValidation(input) &&
		(requiresValidatedCatalog(input) || !input.executorHasSnapshot || !input.agentAvailable);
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
		const requiresCatalog = requiresValidatedCatalog(input);
		if (!skipsCatalogValidation(input)) {
			if (!input.executorReady) return { kind: 'blocked', reason: 'executor-unavailable' };
			if (!input.catalogValidated) {
				if (requiresCatalog || !input.executorHasSnapshot || !input.agentAvailable) {
					return { kind: 'blocked', reason: 'catalog-loading' };
				}
			} else {
				if (!input.agentAvailable) return { kind: 'blocked', reason: 'agent-unavailable' };
				if (!input.providerAvailable) return { kind: 'blocked', reason: 'provider-unavailable' };
			}
		}
	}
	if (input.caller === 'composer') {
		if (input.transformPending) return { kind: 'blocked', reason: 'transform-pending' };
		if (input.unsupportedAttachments) return { kind: 'blocked', reason: 'unsupported-attachments' };
	}
	if (!input.text.trim() && !input.attachmentCount) return { kind: 'blocked', reason: 'empty' };
	return { kind: 'ready' };
}
