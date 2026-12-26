import { waitForSubmission } from './submission-wait.js';
import { compactChat } from '$lib/api/chats.js';
import { ApiMutationOutcomeUnknownError } from '$lib/api/client.js';
import { scheduleChatPrompt } from '$lib/api/scheduled-prompts.js';
import type { ScheduledPromptExecutionSelection } from '$shared/scheduled-prompts';
import type { ChatListEntry } from '$shared/chat-list';
import type { ApiProviderCatalogEntry } from '$shared/api-providers';
import { effectiveExecutorId } from '$shared/executors';
import { ConversationForkHandoffService } from './conversation-fork-handoff-service.js';
import {
	steerSubmissionRejection,
	steerSubmissionRejectionNotice,
} from './steer-submission-policy.js';
import type { ChatSessionRecord, SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import type { PendingTurnReply } from './conversation-turn-replies.js';
import { parseForkCommand } from '$lib/chat/composer/fork-command.js';
import { parseHandoffCommand } from '$lib/chat/composer/handoff-command.js';
import {
	parseCompactCommand,
	parseMoveChatBoundaryCommand,
	parseRenameCommand,
	parseScheduleInCommand,
	parseSteerCommand,
	parseTagCommand,
	isLiteralAppCommand,
} from '$lib/chat/composer/slash-commands.js';
import type { ScheduleInCommandError } from '$lib/chat/composer/slash-commands.js';
import { createClientCommandId } from '$lib/chat/conversation/client-command-id.js';
import { formatScheduledInstant } from '$lib/scheduling/local-schedule.js';
import { errorDetail } from '$lib/chat/conversation/conversation-submission-helpers.js';
import { AcceptedInputSubmissionService } from '$lib/chat/conversation/accepted-input-submission-service.js';
import type { TranscriptMessage } from '$shared/chat-view';
import type { ConversationSubmissionOutcome } from './conversation-submission-outcome.js';
import * as m from '$lib/paraglide/messages.js';
import type { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte.js';
import type {
	ApplyChatTagDeltaRequest,
	ChatTagsMutationResponse,
} from '$shared/chat-tag-mutations';
import type { ChatTagReconciliationKind } from '$lib/chat/sessions/chat-sessions-contract.js';
import { ChatTagMutationBlockedError } from '$lib/chat/sessions/chat-tag-mutation-result.js';

interface SlashCommandSessions {
	selectedChatId: string | null;
	byId: Record<string, ChatSessionRecord>;
	renameChat(chatId: string, newTitle: string): Promise<boolean>;
	tagReconciliationKind(chatId: string): ChatTagReconciliationKind;
	applyChatTagDelta(request: ApplyChatTagDeltaRequest): Promise<ChatTagsMutationResponse>;
	upsertServerChat(entry: ChatListEntry): void;
	setSelectedChatId(chatId: string | null): void;
}

interface SlashCommandChatState {
	activeChatId: string | null;
	entries: readonly TranscriptMessage[];
	isUserScrolledUp: boolean;
	getCursorForChat(chatId: string): { transcriptViewId: string };
	getCursor(): { transcriptViewId: string; lastOrdinal: number };
	appendLocalNoticeForChat(chatId: string, noticeType: LocalNoticeType, content: string): void;
	noticeRevisionForChat(chatId: string): number;
	clearLocalNoticesForChat(chatId: string, throughRevision?: number): void;
}

export interface ConversationForkSource {
	readonly transcript: Pick<SlashCommandChatState, 'entries' | 'getCursor'>;
	readonly refetchTranscript?: () => Promise<void>;
}

interface SlashCommandComposerState {
	inputText: string;
	images: File[];
	readonly contentRevision: number;
	clearAfterSubmit(chatId: string): number;
	restoreDraftIfRevision(
		chatId: string,
		expectedRevision: number,
		text: string,
		images: readonly File[],
	): boolean;
}

interface SlashCommandModelCatalog {
	readonly isValidated: boolean;
	readonly apiProviderCatalog: readonly Pick<ApiProviderCatalogEntry, 'id' | 'revision'>[];
	supportsFork(agentId: SessionAgentId): boolean;
	supportsForkWhileRunning(agentId: SessionAgentId): boolean;
	supportsSteering(agentId: SessionAgentId): boolean;
}

export interface ConversationSlashCommandDeps {
	pendingSettings(chatId: string): Promise<boolean> | null;
	sessions: SlashCommandSessions;
	moveChatToBoundary: SidebarOrderController['moveChatToBoundary'];
	chatState: SlashCommandChatState;
	composerState: SlashCommandComposerState;
	refreshForkSource(chatId: string, executorId: string): Promise<void>;
	trackTurnReply(chatId: string): PendingTurnReply;
	modelCatalogForExecutor(executorId: string): SlashCommandModelCatalog;
	navigation: {
		navigateToChat?(chatId: string): void;
		openForkedChat(chatId: string, sourceChatId: string): void;
	};
	refetchTranscript?: (chatId: string) => Promise<void>;
	confirmHandoffFork?: (reason: string) => Promise<boolean>;
	scrollToBottom(): void;
}

export type SlashCommandSubmissionResolution =
	| {
			kind: 'handled';
			outcome: ConversationSubmissionOutcome | Promise<ConversationSubmissionOutcome>;
	  }
	| { kind: 'steer'; content: string }
	| { kind: 'continue'; content: string };

interface SlashCommandInput {
	transcriptViewId?: string;
	chatId: string;
	chat: ChatSessionRecord;
	text: string;
	images: File[];
	ownsComposer: boolean;
	executionPolicy?: 'conversation' | 'literal';
	expectedSelection?: ScheduledPromptExecutionSelection;
}

interface ReadyCommand {
	call(): Promise<string | boolean>;
	failure?(error: unknown): { outcome: 'rejected' | 'unknown'; content: string };
}

type CommandEntry = (input: SlashCommandInput) => ReadyCommand | string | null;

export class ConversationSlashCommandService {
	readonly #forkHandoff: ConversationForkHandoffService;
	readonly #scheduling = new Set<string>();
	readonly #tagMutationTails = new Map<string, Promise<void>>();

	constructor(
		private readonly deps: ConversationSlashCommandDeps,
		acceptedInputs = new AcceptedInputSubmissionService(),
	) {
		this.#forkHandoff = new ConversationForkHandoffService(deps, acceptedInputs, (chat, submit) =>
			this.#submitAfterPendingSettings(chat, false, submit),
		);
	}

	readonly #commands: Record<string, CommandEntry> = {
		rename: ({ text, chat, chatId, images }) => {
			const command = parseRenameCommand(text);
			if (!command) return null;
			if (!command.title) return m.chat_notice_rename_title_required();
			if (chat.status !== 'running') return m.chat_notice_cannot_rename_draft();
			if (images.length) return m.chat_notice_rename_attachments();
			return { call: () => this.deps.sessions.renameChat(chatId, command.title) };
		},
		move: ({ text, chat, chatId, images }) => {
			const command = parseMoveChatBoundaryCommand(text);
			if (command.kind === 'not-command') return null;
			if (command.kind === 'invalid') return m.chat_notice_move_arguments();
			if (chat.status === 'draft') return m.chat_notice_move_draft();
			if (images.length) return m.chat_notice_move_attachments();
			return {
				call: async () => {
					const result = await this.deps.moveChatToBoundary(chatId, command.boundary);
					return result ? moveChatNotice(command.boundary, result.changed) : false;
				},
			};
		},
		tag: ({ text, chatId, images }) => {
			const command = parseTagCommand(text);
			if (command.kind === 'not-command') return null;
			if (command.kind === 'invalid') return m.chat_notice_tag_arguments();
			if (images.length) return m.chat_notice_tag_attachments();
			const { sessions } = this.deps;
			const add = command.action === 'add';
			return {
				call: async () => {
					const mutation = await sessions.applyChatTagDelta({
						chatId,
						...(add ? { addTags: command.tags } : { removeTags: command.tags }),
					});
					const changed = add ? mutation.addedTags : mutation.removedTags;
					if (!changed.length) return m.chat_notice_tags_unchanged();
					const tags = changed.join(', ');
					return add ? m.chat_notice_tags_added({ tags }) : m.chat_notice_tags_removed({ tags });
				},
				failure: (error) => ({
					outcome: 'rejected',
					content: tagMutationFailureNotice(error, sessions.tagReconciliationKind(chatId)),
				}),
			};
		},
		in: ({ text, chat, chatId, images, executionPolicy, expectedSelection }) => {
			const command = parseScheduleInCommand(text, executionPolicy);
			if (command.kind === 'not-command') return null;
			if (command.kind === 'invalid') return scheduleInErrorMessage(command.error);
			if (chat.status === 'draft') return m.chat_notice_schedule_in_draft();
			if (images.length) return m.chat_notice_schedule_in_attachments();
			const { duration, prompt } = command;
			return {
				call: async () => {
					const result = await scheduleChatPrompt({
						chatId, duration, prompt,
						...(expectedSelection === undefined ? {} : { expectedSelection }),
					});
					return m.chat_notice_schedule_in_success({
						time: formatScheduledInstant(result.scheduledPrompt.schedule.nextRunAt),
					});
				},
				failure: (error) => error instanceof ApiMutationOutcomeUnknownError
					? {
							outcome: 'unknown',
							content: m.chat_notice_schedule_in_unconfirmed({ command: `/in ${duration} ${prompt}` }),
						}
					: {
							outcome: 'rejected',
							content: m.chat_notice_schedule_in_failed({ detail: errorDetail(error) }),
						},
			};
		},
	};

	#submitAfterPendingSettings(
		chat: ChatSessionRecord,
		ownsComposer: boolean,
		submit: (current: ChatSessionRecord) => Promise<ConversationSubmissionOutcome>,
	): Promise<ConversationSubmissionOutcome> {
		const { sessions, composerState } = this.deps;
		const { id, agentOwnershipEpoch, executorId, agentId } = chat;
		const draftRevision = composerState.contentRevision;
		return waitForSubmission<ConversationSubmissionOutcome>(
			{ scriptPolicy: id, settings: this.deps.pendingSettings(id) },
			{
				chat: () => Boolean(sessions.byId[id]),
				ownership: () => sessions.byId[id].agentOwnershipEpoch === agentOwnershipEpoch,
				executor: () => sessions.byId[id].executorId === executorId,
				agent: () => sessions.byId[id].agentId === agentId,
				selection: () => !ownsComposer || sessions.selectedChatId === id,
				draft: () => !ownsComposer || composerState.contentRevision === draftRevision,
			},
			(failure) => {
				if (failure === 'selection' || failure === 'draft') return 'no-op';
				return failure ? 'rejected' : submit(sessions.byId[id]);
			},
		) ?? submit(chat);
	}

	dispatchSubmission(input: SlashCommandInput): SlashCommandSubmissionResolution {
		const { chatState } = this.deps;
		const shownNotices = chatState.noticeRevisionForChat(input.chatId);
		const resolution = this.#resolveSubmission(input);
		if (resolution.kind === 'handled') chatState.clearLocalNoticesForChat(input.chatId, shownNotices);
		return resolution;
	}

	#resolveSubmission(input: SlashCommandInput): SlashCommandSubmissionResolution {
		const policy = input.executionPolicy ?? 'conversation';
		if (policy === 'literal' && !isLiteralAppCommand(input.text)) {
			return { kind: 'continue', content: input.text };
		}
		const { chat, chatId, images, ownsComposer, text } = input;
		const reject = (content: string): SlashCommandSubmissionResolution => {
			this.deps.chatState.appendLocalNoticeForChat(chatId, 'error', content);
			return { kind: 'handled', outcome: 'rejected' };
		};
		for (const [name, prepare] of Object.entries(this.#commands)) {
			const command = prepare(input);
			if (command === null) continue;
			return { kind: 'handled', outcome: this.#runShared(name, command, input) };
		}

		const catalog = this.deps.modelCatalogForExecutor(effectiveExecutorId(chat.executorId));
		const agentId = chat.agentId as SessionAgentId;
		const steer = parseSteerCommand(text);
		if (steer.kind !== 'not-command') {
			const prompt = steer.kind === 'valid' ? steer.prompt : '';
			const reason = steerSubmissionRejection({
				prompt,
				supportsSteering: catalog.supportsSteering(agentId),
				attachmentCount: images.length,
			});
			return reason ? reject(steerSubmissionRejectionNotice(reason)) : { kind: 'steer', content: prompt };
		}
		const execute = (
			submit: (current: ChatSessionRecord) => Promise<ConversationSubmissionOutcome>,
		): SlashCommandSubmissionResolution => ({
			kind: 'handled',
			outcome: this.#submitAfterPendingSettings(chat, ownsComposer, submit),
		});
		const fork = catalog.supportsFork(agentId) && parseForkCommand(text);
		if (fork) {
			if (!fork.message && images.length) return reject(m.chat_notice_fork_attachments());
			if (chat.status === 'running' && chat.isProcessing && !catalog.supportsForkWhileRunning(agentId)) {
				return reject(m.chat_notice_cannot_fork_processing());
			}
			return execute((current) =>
				this.submitForkCommand(chatId, current, fork.message, images, ownsComposer, input.transcriptViewId),
			);
		}
		const handoff = parseHandoffCommand(text);
		if (handoff) {
			return execute((current) =>
				this.submitHandoffCommand(chatId, current, handoff.message, images, ownsComposer),
			);
		}
		const compact = parseCompactCommand(text);
		if (compact) {
			if (images.length) return reject(m.chat_notice_compact_attachments());
			return execute((current) =>
				this.submitCompactCommand(chatId, current, compact.instructions, ownsComposer),
			);
		}
		return { kind: 'continue', content: text };
	}

	async #runShared(
		name: string,
		command: ReadyCommand | string,
		{ chatId, ownsComposer }: SlashCommandInput,
	): Promise<ConversationSubmissionOutcome> {
		if (typeof command === 'string') {
			this.deps.chatState.appendLocalNoticeForChat(chatId, 'error', command);
			return 'rejected';
		}
		if (name === 'in') {
			if (this.#scheduling.has(chatId)) return 'no-op';
			this.#scheduling.add(chatId);
		}
		const { composerState, chatState } = this.deps;
		const text = composerState.inputText;
		const images = [...composerState.images];
		const revision = ownsComposer ? composerState.clearAfterSubmit(chatId) : null;
		const restore = () => {
			if (revision !== null) composerState.restoreDraftIfRevision(chatId, revision, text, images);
		};
		const run = async (): Promise<ConversationSubmissionOutcome> => {
			try {
				const result = await command.call();
				if (result === false) {
					restore();
					return 'rejected';
				}
				if (typeof result === 'string') {
					chatState.appendLocalNoticeForChat(chatId, 'info', result);
					if (chatState.activeChatId === chatId) {
						chatState.isUserScrolledUp = false;
						this.deps.scrollToBottom();
					}
				}
				return 'accepted';
			} catch (error) {
				if (!command.failure) throw error;
				const failure = command.failure(error);
				if (failure.outcome !== 'unknown') restore();
				chatState.appendLocalNoticeForChat(chatId, 'error', failure.content);
				return failure.outcome;
			} finally {
				if (name === 'in') this.#scheduling.delete(chatId);
			}
		};
		return name === 'tag' ? this.#enqueueTagMutation(chatId, run) : run();
	}

	#enqueueTagMutation(
		chatId: string,
		mutation: () => Promise<ConversationSubmissionOutcome>,
	): Promise<ConversationSubmissionOutcome> {
		const previous = this.#tagMutationTails.get(chatId) ?? Promise.resolve();
		const result = previous.then(mutation, mutation);
		const settled = result.then(
			() => undefined,
			() => undefined,
		);
		this.#tagMutationTails.set(chatId, settled);
		void settled.then(() => {
			if (this.#tagMutationTails.get(chatId) === settled) this.#tagMutationTails.delete(chatId);
		});
		return result;
	}

	async submitCompactCommand(
		chatId: string,
		chat: ChatSessionRecord,
		instructions: string,
		clearComposer: boolean,
	): Promise<ConversationSubmissionOutcome> {
		const { deps } = this;
		if (chat.status !== 'running') {
			deps.chatState.appendLocalNoticeForChat(
				chatId,
				'error',
				m.chat_notice_cannot_compact_draft(),
			);
			return 'rejected';
		}

		const previousText = deps.composerState.inputText;
		const previousImages = [...deps.composerState.images];
		const clearedRevision = clearComposer ? deps.composerState.clearAfterSubmit(chatId) : null;

		try {
			await compactChat({
				chatId,
				clientRequestId: createClientCommandId(),
				instructions: instructions || undefined,
			});
			return 'accepted';
		} catch (error) {
			if (clearedRevision !== null) {
				deps.composerState.restoreDraftIfRevision(
					chatId,
					clearedRevision,
					previousText,
					previousImages,
				);
			}
			deps.chatState.appendLocalNoticeForChat(
				chatId,
				'error',
				m.chat_notice_failed_compact({ detail: errorDetail(error) }),
			);
			return 'rejected';
		}
	}

	submitHandoffCommand(
		...args: Parameters<ConversationForkHandoffService['submitHandoffCommand']>
	): Promise<ConversationSubmissionOutcome> {
		return this.#forkHandoff.submitHandoffCommand(...args);
	}

	submitForkCommand(
		...args: Parameters<ConversationForkHandoffService['submitForkCommand']>
	): Promise<ConversationSubmissionOutcome> {
		return this.#forkHandoff.submitForkCommand(...args);
	}

	forkChat(...args: Parameters<ConversationForkHandoffService['forkChat']>): Promise<void> {
		return this.#forkHandoff.forkChat(...args);
	}
}

function moveChatNotice(boundary: 'top' | 'bottom', changed: boolean): string {
	if (boundary === 'top') {
		return changed ? m.chat_notice_move_top_success() : m.chat_notice_move_top_unchanged();
	}
	return changed ? m.chat_notice_move_bottom_success() : m.chat_notice_move_bottom_unchanged();
}

function tagMutationFailureNotice(error: unknown, kind: ChatTagReconciliationKind): string {
	if (error instanceof ChatTagMutationBlockedError) return m.chat_tags_mutation_blocked();
	switch (kind) {
		case 'durability':
			return m.chat_tags_confirmation_unknown();
		case 'committed-refresh':
			return m.chat_tags_refresh_required();
		case 'conflict-refresh':
			return m.chat_tags_conflict_refresh_required();
		case null:
			return m.notifications_update_chat_tags_failed();
	}
}

function scheduleInErrorMessage(error: ScheduleInCommandError): string {
	switch (error) {
		case 'missing':
			return m.chat_notice_schedule_in_duration_required();
		case 'sub-minute-unsupported':
			return m.chat_notice_schedule_in_sub_minute_unsupported();
		case 'invalid-format':
			return m.chat_notice_schedule_in_duration_invalid();
		case 'too-short':
			return m.chat_notice_schedule_in_duration_too_short();
		case 'too-long':
			return m.chat_notice_schedule_in_duration_too_long();
		case 'prompt-required':
			return m.chat_notice_schedule_in_prompt_required();
		case 'slash-prompt-unsupported':
			return m.chat_notice_schedule_in_slash_prompt_unsupported();
	}
}
