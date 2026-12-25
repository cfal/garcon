import type { ChatStartupConfig } from '../sessions/chat-session-types.js';
import { isClearCommand } from '../composer/slash-commands.js';
import type { SlashCommandSubmissionResolution } from './conversation-slash-command-service.js';
import type { SubmissionReadiness, SubmissionReadinessInput } from './submission-readiness.js';

interface EntryInput {
	caller: SubmissionReadinessInput['caller'];
	text: string;
	attachmentCount: number;
	isDraft: boolean;
	startup: ChatStartupConfig | undefined;
	readiness: SubmissionReadiness;
	literalOwner: boolean;
	literalInput: boolean;
}

export function planSubmission(input: EntryInput) {
	const { caller, text, isDraft, startup, readiness } = input;
	const automatic = caller === 'automatic-start';
	if (!automatic && isClearCommand(text)) {
		if (isDraft) return { kind: 'blocked', reason: 'draft-clear' } as const;
		if (readiness.kind === 'blocked' && readiness.reason === 'admission-pending') return readiness;
		if (!input.literalOwner) return { kind: 'blocked', reason: 'unsupported-clear' } as const;
		if (input.attachmentCount) return { kind: 'blocked', reason: 'clear-attachments' } as const;
		return { kind: 'clear' } as const;
	}
	if (automatic && (!isDraft || (!startup?.firstMessage?.trim() && !startup?.initialImages?.length)))
		return { kind: 'blocked', reason: 'inactive-start' } as const;
	if (readiness.kind === 'blocked') {
		if (automatic && readiness.reason !== 'admission-pending' && readiness.reason !== 'empty')
			return { kind: 'blocked', reason: 'unavailable-start' } as const;
		return readiness;
	}
	if (automatic && input.literalInput) return { kind: 'draft', text } as const;
	const content = input.literalOwner ? text : text.trim();
	if (content.trimStart().startsWith('/')) return { kind: 'command', text: content } as const;
	return { kind: automatic ? 'draft' : 'send', text: content } as const;
}

export function planAfterCommand(input: {
	resolution: SlashCommandSubmissionResolution;
	literal: boolean;
	isDraft: boolean;
	startup: ChatStartupConfig | undefined;
	handoffChanged: boolean;
	activeTurn: boolean;
}) {
	const { resolution, startup } = input;
	if (resolution.kind !== 'continue') return resolution;
	const text = input.literal ? resolution.content : resolution.content.trim();
	if (input.isDraft) {
		if (!startup) return { kind: 'blocked', reason: 'missing-startup' } as const;
		return { kind: 'draft', text, startup, activeTurn: input.activeTurn } as const;
	}
	if (input.handoffChanged) return { kind: 'blocked', reason: 'handoff-changed' } as const;
	return { kind: 'send', text, activeTurn: input.activeTurn } as const;
}

export type SubmissionBlockReason = Extract<
	ReturnType<typeof planSubmission> | ReturnType<typeof planAfterCommand>,
	{ kind: 'blocked' }
>['reason'];

export type DeliveryPlan = Extract<ReturnType<typeof planAfterCommand>, { kind: 'draft' | 'send' }>;

export function planSteerPreference(input: {
	activeTurn: boolean;
	changesOwner: boolean;
	commandTarget: SubmissionReadinessInput['commandTarget'];
}) {
	if (!input.activeTurn || input.changesOwner || input.commandTarget === 'controller')
		return { kind: 'send' } as const;
	return { kind: 'steer' } as const;
}
