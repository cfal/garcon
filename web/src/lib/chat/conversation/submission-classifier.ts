import type { ChatStartupConfig } from '../sessions/chat-session-types.js';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';

export type AcceptedInputRoute = { kind: 'draft'; startup: ChatStartupConfig } | { kind: 'run' } | { kind: 'queue' };

export interface SubmissionClassificationInput {
	draft: ChatStartupConfig | undefined;
	pinned: boolean;
	isProcessing: boolean;
	control: ChatExecutionControlState | null;
}

export function requiresQueuedSubmission(
	input: Pick<SubmissionClassificationInput, 'isProcessing' | 'control'>,
): boolean {
	const queue = input.control?.queue ?? null;
	return input.isProcessing || (queue?.entries.length ?? 0) > 0 || queue?.pause != null;
}

export function classifySubmission(input: SubmissionClassificationInput): AcceptedInputRoute {
	if (input.draft) return { kind: 'draft', startup: input.draft };
	return input.pinned || requiresQueuedSubmission(input) ? { kind: 'queue' } : { kind: 'run' };
}

export function canQueueRefusedRun(input: {
	text: string;
	changesSettings: boolean;
	model?: string;
	savedModel: string | null;
}): boolean {
	return !input.changesSettings && !input.text.trimStart().startsWith('/') &&
		(input.model === undefined || input.model === input.savedModel);
}
