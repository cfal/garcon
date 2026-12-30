import {
	AssistantMessage,
	AssistantProgressMessage,
	CliRowMessage,
	ExternalToolUseMessage,
	McpToolUseMessage,
	PermissionRequestMessage,
	UnknownToolUseMessage,
	UserMessage,
	isToolUseMessage,
} from '$shared/chat-types';
import type { ChatDisplayRow } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import { trailingDiagnosticNoticeDuplicate, commandResultPresentation } from '$lib/chat/transcript/command-result-presentation.js';
import {
	isHiddenBashToolUse,
	type BashCommandMatcher,
} from '$lib/chat/transcript/hidden-bash-commands.js';
import { stripReplyParentPrefix } from '$shared/user-message-presentation';
import { cliPresentationLabel } from '$lib/chat/transcript/cli-presentation-style';
import {
	conversationFeedMutationKindsSince,
	type ConversationFeedMutationClock,
} from '$lib/chat/transcript/conversation-feed-mutations.js';
import {
	TOOL_DISPLAY_REGISTRY,
	getToolDisplayLabel,
} from '$lib/chat/tools/tool-display-registry.js';
import * as m from '$lib/paraglide/messages.js';

const ANNOUNCEMENT_LINEAGE_LIMIT = 512;
export const CHAT_FEED_ANNOUNCEMENT_BATCH_MS = 350;

export type ConversationFeedAnnouncementChunk =
	{ kind: 'stream'; rowId: string; source: string } | { kind: 'discrete'; text: string };

export type ConversationFeedAnnouncementUpdate =
	{ kind: 'clear' } | { kind: 'announce'; chunks: ConversationFeedAnnouncementChunk[] };

function isAnnounceableResponseMessageType(
	messageType: string,
	hiddenToolTypes: readonly string[],
): boolean {
	if (messageType === 'assistant-message' || messageType === 'assistant-progress' || messageType === 'permission-request'
		|| messageType === 'command-output' || messageType === 'command-result') return true;
	if (
		messageType === 'unknown-tool-use' ||
		messageType === 'external-tool-use' ||
		messageType === 'mcp-tool-use' ||
		hiddenToolTypes.includes(messageType)
	) {
		return false;
	}
	const displayRule = TOOL_DISPLAY_REGISTRY[messageType];
	return displayRule !== undefined && displayRule.input.mode !== 'hidden';
}

function rememberAnnouncementLineage(ids: Set<string>, id: string): void {
	ids.delete(id);
	ids.add(id);
	while (ids.size > ANNOUNCEMENT_LINEAGE_LIMIT) {
		const oldest = ids.values().next().value;
		if (oldest === undefined) return;
		ids.delete(oldest);
	}
}

interface ConversationFeedAnnouncerInput {
	surfaceIdentity: string;
	rows: ChatDisplayRow[];
	mutationClock: ConversationFeedMutationClock;
	visible: boolean;
	pinnedToBottom: boolean;
	isLiveWindow: boolean;
	detachedStatus: string;
	hiddenToolTypes: readonly string[];
	hiddenBashCommands: BashCommandMatcher | null;
	scriptApprovalId?: string;
	floatingPermissionOccurrences: readonly string[];
}

function announcementText(update: ConversationFeedAnnouncementUpdate): string {
	if (update.kind === 'clear') return '';
	return update.chunks
		.map((chunk) => (chunk.kind === 'stream' ? plainAnnouncementText(chunk.source) : chunk.text))
		.filter(Boolean)
		.join('\n');
}

export class ConversationFeedAnnouncementBatcher {
	#pending: ConversationFeedAnnouncementChunk[] = [];
	#timer: ReturnType<typeof setTimeout> | null = null;
	#cleared = false;

	constructor(private readonly publish: (text: string) => void) {}

	enqueue(update: ConversationFeedAnnouncementUpdate): void {
		if (update.kind === 'clear') {
			this.#cancelPending();
			if (!this.#cleared) {
				this.#cleared = true;
				this.publish('');
			}
			return;
		}

		for (const chunk of update.chunks) {
			const previous = this.#pending.at(-1);
			if (
				chunk.kind === 'stream' &&
				previous?.kind === 'stream' &&
				previous.rowId === chunk.rowId
			) {
				previous.source += chunk.source;
			} else {
				this.#pending.push({ ...chunk });
			}
		}
		if (this.#timer !== null || this.#pending.length === 0) return;
		this.#timer = setTimeout(() => this.#flush(), CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
	}

	destroy(): void {
		this.#cancelPending();
	}

	#flush(): void {
		this.#timer = null;
		const update = { kind: 'announce' as const, chunks: this.#pending };
		this.#pending = [];
		const text = announcementText(update);
		if (text) {
			this.#cleared = false;
			this.publish(text);
		}
	}

	#cancelPending(): void {
		if (this.#timer !== null) clearTimeout(this.#timer);
		this.#timer = null;
		this.#pending = [];
	}
}

export function announcementForAppendedRow(
	row: ChatDisplayRow,
	hiddenToolTypes: readonly string[],
	hiddenBashCommands?: BashCommandMatcher | null,
): string | null {
	if (row.kind === 'local-notice') return plainAnnouncementText(row.content) || null;
	const message = row.message;
	if (message.type === 'command-result' && commandResultPresentation(message.result) === 'hidden') return null;
	if (message.type === 'command-output' || message.type === 'command-result'
		|| (message.type === 'user-message' && message.metadata?.contentMode === 'literal')) {
		return message.content.length <= 4096 ? message.content : `${message.content.slice(0, 4096)}...`;
	}
	if (message instanceof UserMessage && message.presentation?.replyFrom) {
		const presentation = message.presentation;
		const label = presentation.style
			? cliPresentationLabel(presentation.style)
			: m.chat_message_inter_agent_received_title();
		const title = presentation.title ? `: ${presentation.title}` : '';
		const body = plainAnnouncementText(
			stripReplyParentPrefix(String(message.content ?? ''), presentation.replyFrom!),
		);
		return `${label}${title}. ${m.chat_message_inter_agent_from()} ${presentation.replyFrom}.${body ? ` ${body}` : ''}`;
	}
	if (message instanceof UserMessage && message.presentation?.style) {
		const label = cliPresentationLabel(message.presentation.style);
		const title = message.presentation.title ? `: ${message.presentation.title}` : '';
		const body = plainAnnouncementText(String(message.content ?? ''));
		return `${label}${title}.${body ? ` ${body}` : ''}`;
	}
	if (message instanceof CliRowMessage) {
		const label = cliPresentationLabel(message.presentation.style);
		const title = message.title ? `: ${message.title}` : '';
		const body = plainAnnouncementText(message.content);
		return `${label}${title}.${body ? ` ${body}` : ''}`;
	}
	if (message instanceof AssistantMessage || message instanceof AssistantProgressMessage || message instanceof UserMessage) {
		return plainAnnouncementText(String(message.content ?? '')) || null;
	}
	if (message instanceof PermissionRequestMessage) return m.chat_permission_permission_required();
	if (!isToolUseMessage(message)) return null;
	if (hiddenBashCommands && isHiddenBashToolUse(message, hiddenBashCommands)) {
		return null;
	}
	if (
		message instanceof UnknownToolUseMessage ||
		message instanceof ExternalToolUseMessage ||
		message instanceof McpToolUseMessage ||
		hiddenToolTypes.includes(message.type) ||
		TOOL_DISPLAY_REGISTRY[message.type]?.input.mode === 'hidden'
	) {
		return null;
	}
	return getToolDisplayLabel(message);
}

export class ConversationFeedAnnouncerState {
	#surfaceIdentity: string | null = null;
	#contentByRowId = new Map<string, string>();
	#rowIds = new Set<string>();
	#tailRowId: string | null = null;
	#floatingPermissionOccurrences = new Set<string>();
	#observedUserRequestIds = new Set<string>();
	#observedPermissionOccurrences = new Set<string>();
	#dataRevision = 0;
	#detachedStatusAnnounced = false;
	#isLiveWindow: boolean | null = null;

	reconcile(input: ConversationFeedAnnouncerInput): string | null {
		const update = this.reconcileUpdate(input);
		if (update === null) return null;
		return announcementText(update) || (update.kind === 'clear' ? '' : null);
	}

	reconcileUpdate(
		input: ConversationFeedAnnouncerInput,
	): ConversationFeedAnnouncementUpdate | null {
		const approval = input.scriptApprovalId && `script:${input.scriptApprovalId}`;
		const floating = approval
			? [...input.floatingPermissionOccurrences, approval]
			: input.floatingPermissionOccurrences;
		const tailRows = input.rows.slice(-ANNOUNCEMENT_LINEAGE_LIMIT);
		if (input.surfaceIdentity !== this.#surfaceIdentity) {
			this.#surfaceIdentity = input.surfaceIdentity;
			this.#contentByRowId = this.#visibleContentByRowId(tailRows);
			this.#rowIds = new Set(tailRows.map((row) => row.id));
			this.#tailRowId = tailRows.at(-1)?.id ?? null;
			this.#floatingPermissionOccurrences = new Set(floating);
			this.#observedUserRequestIds = this.#userRequestIds(tailRows);
			this.#observedPermissionOccurrences = this.#permissionOccurrences(
				tailRows,
				floating,
			);
			this.#dataRevision = input.mutationClock.dataRevision;
			this.#detachedStatusAnnounced = false;
			this.#isLiveWindow = input.isLiveWindow;
			return { kind: 'clear' };
		}

		const previousDataRevision = this.#dataRevision;
		const windowModeChanged = this.#isLiveWindow !== input.isLiveWindow;
		const clearedDetachedStatus = windowModeChanged && this.#detachedStatusAnnounced;
		if (windowModeChanged) {
			this.#detachedStatusAnnounced = false;
			this.#isLiveWindow = input.isLiveWindow;
		}
		const priorContent = this.#contentByRowId;
		const priorRowIds = this.#rowIds;
		const priorTailRowId = this.#tailRowId;
		const nextContent = this.#visibleContentByRowId(tailRows);
		const nextFloatingPermissionOccurrences = new Set(floating);
		const addedFloatingPermissionOccurrences = floating.filter(
			(occurrence) => !this.#floatingPermissionOccurrences.has(occurrence),
		);
		this.#contentByRowId = nextContent;
		this.#rowIds = new Set(tailRows.map((row) => row.id));
		this.#tailRowId = tailRows.at(-1)?.id ?? null;
		this.#floatingPermissionOccurrences = nextFloatingPermissionOccurrences;
		this.#dataRevision = input.mutationClock.dataRevision;
		const resumedLiveEnd =
			this.#detachedStatusAnnounced && input.visible && input.isLiveWindow && input.pinnedToBottom;
		if (resumedLiveEnd) this.#detachedStatusAnnounced = false;
		const addedPermissionAnnouncements = addedFloatingPermissionOccurrences.filter((occurrence) => {
			if (this.#observedPermissionOccurrences.has(occurrence)) return false;
			rememberAnnouncementLineage(this.#observedPermissionOccurrences, occurrence);
			return true;
		});
		if (!input.visible) {
			this.#rememberLineages(tailRows, floating);
			return { kind: 'clear' };
		}
		if (!input.isLiveWindow) {
			this.#rememberLineages(tailRows, floating);
			const responseUpdatedOutsideWindow = Object.entries(
				input.mutationClock.lastResponseRevisionByMessageType,
			).some(
				([messageType, revision]) =>
					revision > previousDataRevision &&
					isAnnounceableResponseMessageType(messageType, input.hiddenToolTypes),
			);
			if (
				this.#detachedStatusAnnounced ||
				(!responseUpdatedOutsideWindow && addedPermissionAnnouncements.length === 0)
			) {
				return clearedDetachedStatus ? { kind: 'clear' } : null;
			}
			this.#detachedStatusAnnounced = true;
			return {
				kind: 'announce',
				chunks: [{ kind: 'discrete', text: input.detachedStatus }],
			};
		}
		const kinds = conversationFeedMutationKindsSince(input.mutationClock, previousDataRevision);
		const hasRowAppend = kinds.has('live-append') || kinds.has('presentation-structure');
		if (!hasRowAppend && addedFloatingPermissionOccurrences.length === 0) {
			return resumedLiveEnd || clearedDetachedStatus ? { kind: 'clear' } : null;
		}

		let lastKnownIndex = priorTailRowId ? tailRows.findIndex((row) => row.id === priorTailRowId) : -1;
		if (lastKnownIndex < 0) lastKnownIndex = tailRows.findLastIndex((row) => priorRowIds.has(row.id));
		const candidatesById = new Map<string, ChatDisplayRow>();
		for (const row of tailRows.slice(lastKnownIndex < 0 ? -1 : lastKnownIndex + 1)) {
			candidatesById.set(row.id, row);
		}
		for (const row of tailRows) {
			const prior = priorContent.get(row.id);
			const next = nextContent.get(row.id);
			if (prior !== undefined && next !== undefined && next !== prior) candidatesById.set(row.id, row);
		}
		const duplicate = trailingDiagnosticNoticeDuplicate(tailRows);
		const duplicateIsAnnounced = duplicate && tailRows.some(row => row.id === duplicate.messageRowId
			&& announcementForAppendedRow(row, input.hiddenToolTypes, input.hiddenBashCommands) !== null);
		const announcementCandidates = [...candidatesById.values()].filter((row) => {
			if (duplicateIsAnnounced && row.id === duplicate.noticeId) return false;
			if (row.kind !== 'message') return true;
			if (row.message instanceof UserMessage) {
				const requestId = row.message.metadata?.clientRequestId;
				if (!requestId) return true;
				if (this.#observedUserRequestIds.has(requestId)) return false;
				rememberAnnouncementLineage(this.#observedUserRequestIds, requestId);
			}
			if (row.message instanceof PermissionRequestMessage) {
				const occurrence = row.message.permissionOccurrenceId;
				if (this.#observedPermissionOccurrences.has(occurrence)) return false;
				rememberAnnouncementLineage(this.#observedPermissionOccurrences, occurrence);
			}
			return true;
		});
		if (!input.pinnedToBottom) {
			const responseUpdated =
				addedPermissionAnnouncements.length > 0 ||
				announcementCandidates.some((row) =>
					this.#isResponseAnnouncement(row, input.hiddenToolTypes, input.hiddenBashCommands),
				);
			if (!responseUpdated || this.#detachedStatusAnnounced) {
				return clearedDetachedStatus ? { kind: 'clear' } : null;
			}
			this.#detachedStatusAnnounced = true;
			return {
				kind: 'announce',
				chunks: [{ kind: 'discrete', text: input.detachedStatus }],
			};
		}

		const announcements = announcementCandidates.flatMap(
			(row): ConversationFeedAnnouncementChunk[] => {
				if (row.kind === 'message' && (row.message instanceof AssistantMessage || row.message instanceof AssistantProgressMessage)) {
					const next = nextContent.get(row.id) ?? '';
					const prior = priorContent.get(row.id) ?? '';
					const suffix = prior && next.startsWith(prior) ? next.slice(prior.length) : next;
					if (!suffix) return [];
					return [{ kind: 'stream', rowId: row.id, source: suffix }];
				}
				const content = announcementForAppendedRow(
					row,
					input.hiddenToolTypes,
					input.hiddenBashCommands,
				);
				return content ? [{ kind: 'discrete', text: content }] : [];
			},
		);
		for (const occurrence of addedPermissionAnnouncements) {
			announcements.push({
				kind: 'discrete',
				text: occurrence === approval ? m.script_approval_title() : m.chat_permission_permission_required(),
			});
		}
		if (announcements.length > 0) return { kind: 'announce', chunks: announcements };
		return clearedDetachedStatus ? { kind: 'clear' } : null;
	}

	#isResponseAnnouncement(
		row: ChatDisplayRow,
		hiddenToolTypes: readonly string[],
		hiddenBashCommands: BashCommandMatcher | null,
	): boolean {
		if (row.kind !== 'message') return false;
		if (row.message.type === 'command-result') return commandResultPresentation(row.message.result) !== 'hidden';
		if (
			row.message instanceof AssistantMessage ||
			row.message instanceof AssistantProgressMessage ||
			row.message.type === 'command-output' ||
			row.message instanceof PermissionRequestMessage
		) {
			return true;
		}
		return (
			isToolUseMessage(row.message) &&
			announcementForAppendedRow(row, hiddenToolTypes, hiddenBashCommands) !== null
		);
	}

	#rememberLineages(rows: ChatDisplayRow[], floatingPermissionOccurrences: readonly string[]): void {
		for (const requestId of this.#userRequestIds(rows)) {
			rememberAnnouncementLineage(this.#observedUserRequestIds, requestId);
		}
		for (const occurrence of this.#permissionOccurrences(rows, floatingPermissionOccurrences)) {
			rememberAnnouncementLineage(this.#observedPermissionOccurrences, occurrence);
		}
	}

	#userRequestIds(rows: ChatDisplayRow[]): Set<string> {
		return new Set(
			rows
				.flatMap((row) => {
					if (row.kind !== 'message' || !(row.message instanceof UserMessage)) return [];
					const requestId = row.message.metadata?.clientRequestId;
					return requestId ? [requestId] : [];
				})
				.slice(-ANNOUNCEMENT_LINEAGE_LIMIT),
		);
	}

	#permissionOccurrences(
		rows: ChatDisplayRow[],
		floatingPermissionOccurrences: readonly string[],
	): Set<string> {
		return new Set(
			[
				...rows.flatMap((row) =>
					row.kind === 'message' && row.message instanceof PermissionRequestMessage
						? [row.message.permissionOccurrenceId]
						: [],
				),
				...floatingPermissionOccurrences,
			].slice(-ANNOUNCEMENT_LINEAGE_LIMIT),
		);
	}

	#visibleContentByRowId(rows: ChatDisplayRow[]): Map<string, string> {
		return new Map(
			rows.flatMap((row) => {
				if (row.kind !== 'message') return [];
				if (!(row.message instanceof AssistantMessage || row.message instanceof AssistantProgressMessage || row.message instanceof UserMessage)) {
					return [];
				}
				return [[row.id, String(row.message.content ?? '')] as const];
			}),
		);
	}

	reset(): void {
		this.#surfaceIdentity = null;
		this.#contentByRowId.clear();
		this.#rowIds.clear();
		this.#tailRowId = null;
		this.#floatingPermissionOccurrences.clear();
		this.#observedUserRequestIds.clear();
		this.#observedPermissionOccurrences.clear();
		this.#dataRevision = 0;
		this.#detachedStatusAnnounced = false;
		this.#isLiveWindow = null;
	}
}

export function plainAnnouncementText(source: string): string {
	return source
		.replace(/```[\s\S]*?```/g, ` ${m.chat_feed_announcement_code_block()} `)
		.replace(/`([^`]+)`/g, '$1')
		.replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
		.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
		.replace(/^\s{0,3}(?:#{1,6}|>|[-*+] |\d+[.)] )\s*/gm, '')
		.replace(/[*_~]/g, '')
		.replace(/\s+/g, ' ')
		.trim();
}
