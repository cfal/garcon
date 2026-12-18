import {
	AskUserQuestionToolUseMessage,
	GarconScriptToolUseMessage,
	GarconScriptUpdateMessage,
	PermissionCancelledMessage,
	PermissionExpiredMessage,
	PermissionRequestMessage,
	PermissionResolvedMessage,
	ToolResultMessage,
	isToolUseMessage,
	parseGarconScriptResultContent,
} from '$shared/chat-types';
import type { ChatMessage, ToolUseChatMessage } from '$shared/chat-types';
import type { ChatDisplayRow } from './active-transcript-state.svelte.js';
import type { InputStatus } from './optimistic-user-input.js';
import type { LocalNoticeRow } from '$lib/chat/transcript/local-notice.js';
import type { PendingPermissionRequest } from '$lib/types/chat';
import { TOOL_DISPLAY_REGISTRY } from '$lib/chat/tools/tool-display-registry.js';
import { resolveDisplayRule, shouldRenderToolResult } from '$lib/chat/tools/tool-display-policy.js';
import { isHiddenBashToolUse, type BashCommandMatcher } from './hidden-bash-commands.js';
import { projectCommandOutput } from '$shared/command-output-projection.js';
import { trailingDiagnosticNoticeDuplicate, commandResultPresentation } from './command-result-presentation.js';

export interface PermissionTerminalState {
	permissionOccurrenceId: string;
	state: 'resolved' | 'cancelled';
	allowed?: boolean;
	reason?: string;
	selectedQuestionOptions?: Record<string, string[]>;
	questionTextAnswers?: Record<string, string>;
}

export interface ConversationFeedMessageRenderItem {
	kind: 'message';
	id: string;
	message: ChatMessage;
	index: number;
	ordinal?: number;
	inputStatus?: InputStatus;
	pairedToolUse?: ToolUseChatMessage;
	permissionWrapperRowId?: string;
}

export type ConversationFeedRenderItem =
	| ConversationFeedMessageRenderItem
	| {
			kind: 'local-notice';
			id: string;
			notice: LocalNoticeRow;
			index: number;
			duplicateOfRowId?: string;
	  };

export interface ConversationFeedRenderModel {
	items: ConversationFeedRenderItem[];
	toolResultByUseRowId: Map<string, ToolResultMessage>;
	toolResultRowIdByUseRowId: Map<string, string>;
	scriptUpdatesByUseRowId: Map<string, readonly GarconScriptUpdateMessage[]>;
	scriptUpdateRowIdsByUseRowId: Map<string, readonly string[]>;
	scriptRowAliasByRowId: Map<string, string>;
	permissionTerminalByOccurrence: Map<string, PermissionTerminalState>;
}

export interface ConversationFeedBinding {
	readonly chatId: string;
	readonly transcriptViewId: string;
	readonly bindingStartOrdinal?: number;
}

export type ConversationFeedItemLayout = 'hidden' | 'standard' | 'permission';

export function filterHiddenToolRenderItems<T extends ConversationFeedRenderItem>(
	items: T[],
	hiddenToolTypes: readonly string[],
	hiddenBashCommands?: BashCommandMatcher | null,
): T[] {
	if (hiddenToolTypes.length === 0 && !hiddenBashCommands) return items;
	const hidden = new Set(hiddenToolTypes);
	const scriptHidden = hidden.has('garcon-script-tool-use') || hidden.has('garcon-script-update');
	return items.filter((item) => {
		if (item.kind !== 'message') return true;
		if (item.message instanceof ToolResultMessage) {
			if (parseGarconScriptResultContent(item.message.content) !== null) return !scriptHidden;
			if (hiddenBashCommands && isHiddenBashToolUse(item.pairedToolUse, hiddenBashCommands)) {
				return false;
			}
			const toolType = item.pairedToolUse?.type;
			return !toolType || !hidden.has(toolType);
		}
		if (item.message.type === 'garcon-script-update' || item.message.type === 'garcon-script-tool-use') {
			return !scriptHidden;
		}
		if (hiddenBashCommands && isHiddenBashToolUse(item.message, hiddenBashCommands)) {
			return false;
		}
		return !hidden.has(item.message.type);
	});
}

export function shouldRenderPairedToolResult(tool: ToolUseChatMessage, result: ToolResultMessage): boolean {
	const rule = resolveDisplayRule(TOOL_DISPLAY_REGISTRY, tool.type);
	return shouldRenderToolResult(rule, { content: result.content, isError: result.isError }, tool);
}

export function conversationFeedItemLayout(
	item: ConversationFeedRenderItem,
): ConversationFeedItemLayout {
	if (item.kind === 'local-notice') return item.duplicateOfRowId ? 'hidden' : 'standard';
	const message = item.message;
	if (message.type === 'command-result' && commandResultPresentation(message.result) === 'hidden') return 'hidden';
	if (
		message instanceof PermissionResolvedMessage ||
		message instanceof PermissionCancelledMessage ||
		message instanceof PermissionExpiredMessage
	) {
		return 'hidden';
	}
	if (message instanceof PermissionRequestMessage) return 'permission';
	if (message instanceof ToolResultMessage) {
		if (parseGarconScriptResultContent(message.content) !== null) {
			return item.pairedToolUse ? 'hidden' : 'standard';
		}
		const tool = item.pairedToolUse;
		if (!tool) return 'hidden';
		if (tool instanceof AskUserQuestionToolUseMessage) {
			return item.permissionWrapperRowId ? 'hidden' : 'permission';
		}
		return shouldRenderPairedToolResult(tool, message) ? 'standard' : 'hidden';
	}
	if (message.type === 'garcon-script-update') {
		return item.pairedToolUse ? 'hidden' : 'standard';
	}
	if (!isToolUseMessage(message)) return 'standard';
	if (message.type === 'exit-plan-mode-tool-use') return 'permission';
	if (message.type === 'enter-plan-mode-tool-use') return 'standard';
	const rule = resolveDisplayRule(TOOL_DISPLAY_REGISTRY, message.type);
	return rule.input.mode === 'hidden' ? 'hidden' : 'standard';
}

interface PendingToolUse {
	rowId: string;
	message: ToolUseChatMessage;
	ordinal?: number;
	permissionWrapperRowId?: string;
	chatId?: string;
	transcriptViewId?: string;
	segment?: number;
}

interface ConversationToolPairs {
	toolResultByUseRowId: Map<string, ToolResultMessage>;
	toolResultRowIdByUseRowId: Map<string, string>;
	toolUseByResultRowId: Map<string, ToolUseChatMessage>;
	permissionWrapperRowIdByResultRowId: Map<string, string>;
	scriptUpdatesByUseRowId: Map<string, readonly GarconScriptUpdateMessage[]>;
	scriptUpdateRowIdsByUseRowId: Map<string, readonly string[]>;
}

function matchesScriptUse(
	candidate: PendingToolUse | undefined,
	toolId: string,
	requestOrdinal: number,
	requestViewId: string,
	binding: ConversationFeedBinding | undefined,
	segment: number,
): candidate is PendingToolUse {
	if (!candidate || !binding) return false;
	if (candidate.message.type !== 'garcon-script-tool-use') return false;
	if (candidate.message.toolId !== toolId) return false;
	if (candidate.ordinal === undefined || candidate.ordinal !== requestOrdinal) return false;
	if (candidate.chatId !== binding.chatId) return false;
	if (candidate.transcriptViewId !== binding.transcriptViewId) return false;
	if (requestViewId !== binding.transcriptViewId) return false;
	return candidate.segment === segment;
}

export class ConversationToolPairing {
	#pendingByToolId = new Map<string, PendingToolUse[]>();
	#scriptUsesByToolId = new Map<string, PendingToolUse[]>();
	#pendingPermissionWrappersByToolId = new Map<string, string[]>();
	#toolResultByUseRowId = new Map<string, ToolResultMessage>();
	#toolResultRowIdByUseRowId = new Map<string, string>();
	#scriptUpdatesByUseRowId = new Map<string, readonly GarconScriptUpdateMessage[]>();
	#scriptUpdateRowIdsByUseRowId = new Map<string, readonly string[]>();
	#seenScriptRows = new Set<string>();
	#bindingIdentity: string | null = null;
	#bindingBoundaryValue: number | undefined;
	#pendingBindingBoundary: number | undefined;
	#segment = 0;

	#resetForBinding(binding: ConversationFeedBinding | undefined): void {
		this.#pendingByToolId.clear();
		this.#scriptUsesByToolId.clear();
		this.#pendingPermissionWrappersByToolId.clear();
		this.#toolResultByUseRowId = new Map();
		this.#toolResultRowIdByUseRowId = new Map();
		this.#scriptUpdatesByUseRowId = new Map();
		this.#scriptUpdateRowIdsByUseRowId = new Map();
		this.#seenScriptRows.clear();
		this.#bindingIdentity = binding ? `${binding.chatId}\0${binding.transcriptViewId}` : null;
		this.#bindingBoundaryValue = binding?.bindingStartOrdinal;
		this.#pendingBindingBoundary = binding?.bindingStartOrdinal;
		this.#segment = 0;
	}

	append(rows: ChatDisplayRow[], binding?: ConversationFeedBinding): ConversationToolPairs {
		const identity = binding ? `${binding.chatId}\0${binding.transcriptViewId}` : null;
		if (identity !== this.#bindingIdentity) this.#resetForBinding(binding);
		else if (binding) {
			if (binding.bindingStartOrdinal !== this.#bindingBoundaryValue) {
				this.#bindingBoundaryValue = binding.bindingStartOrdinal;
				this.#pendingBindingBoundary = binding.bindingStartOrdinal;
			}
		}
		let bindingStartOrdinal = this.#pendingBindingBoundary;
		let segment = this.#segment;
		const pendingByToolId = this.#pendingByToolId;
		const scriptUsesByToolId = this.#scriptUsesByToolId;
		const pendingPermissionWrappersByToolId = this.#pendingPermissionWrappersByToolId;
		let toolResultByUseRowId = this.#toolResultByUseRowId;
		let toolResultRowIdByUseRowId = this.#toolResultRowIdByUseRowId;
		let scriptUpdatesByUseRowId = this.#scriptUpdatesByUseRowId;
		let scriptUpdateRowIdsByUseRowId = this.#scriptUpdateRowIdsByUseRowId;
		const toolUseByResultRowId = new Map<string, ToolUseChatMessage>();
		const permissionWrapperRowIdByResultRowId = new Map<string, string>();
		for (const row of rows) {
			if (row.kind !== 'message') continue;
			const message = row.message;
			const startsBinding = bindingStartOrdinal !== undefined && row.ordinal !== undefined && row.ordinal >= bindingStartOrdinal;
			if (startsBinding || message.type === 'agent-switch') {
				pendingByToolId.clear();
				scriptUsesByToolId.clear();
				pendingPermissionWrappersByToolId.clear();
				segment += 1;
				if (startsBinding) bindingStartOrdinal = undefined;
				if (message.type === 'agent-switch') continue;
			}
			if (
				message instanceof PermissionRequestMessage &&
				message.requestedTool instanceof AskUserQuestionToolUseMessage
			) {
				const toolId = message.requestedTool.toolId;
				const pendingUse = pendingByToolId
					.get(toolId)
					?.find(
						(candidate) =>
							candidate.message instanceof AskUserQuestionToolUseMessage &&
							!candidate.permissionWrapperRowId,
					);
				if (pendingUse) {
					pendingUse.permissionWrapperRowId = row.id;
				} else {
					const wrappers = pendingPermissionWrappersByToolId.get(toolId) ?? [];
					wrappers.push(row.id);
					pendingPermissionWrappersByToolId.set(toolId, wrappers);
				}
				continue;
			}
			if (isToolUseMessage(message)) {
				const pendingUse: PendingToolUse = { rowId: row.id, message, ordinal: row.ordinal };
				if (message instanceof GarconScriptToolUseMessage) {
					if (!binding) continue;
					const requestKey = `request:${row.id}`;
					if (this.#seenScriptRows.has(requestKey)) continue;
					this.#seenScriptRows.add(requestKey);
					pendingUse.chatId = binding.chatId;
					pendingUse.transcriptViewId = binding.transcriptViewId;
					pendingUse.segment = segment;
					const pending = scriptUsesByToolId.get(message.toolId) ?? [];
					pending.push(pendingUse);
					scriptUsesByToolId.set(message.toolId, pending);
					continue;
				}
				const pending = pendingByToolId.get(message.toolId) ?? [];
				if (message instanceof AskUserQuestionToolUseMessage) {
					const wrappers = pendingPermissionWrappersByToolId.get(message.toolId);
					const permissionWrapperRowId = wrappers?.shift();
					if (permissionWrapperRowId) pendingUse.permissionWrapperRowId = permissionWrapperRowId;
					if (wrappers?.length === 0) pendingPermissionWrappersByToolId.delete(message.toolId);
				}
				pending.push(pendingUse);
				pendingByToolId.set(message.toolId, pending);
				continue;
			}
			if (message instanceof GarconScriptUpdateMessage) {
				const seenKey = `update:${row.id}`;
				if (this.#seenScriptRows.has(seenKey)) continue;
				const pending = scriptUsesByToolId.get(message.toolId);
				const toolUse = pending?.find((candidate) =>
					matchesScriptUse(
						candidate,
						message.toolId,
						message.requestOrdinal,
						message.requestViewId,
						binding,
						segment,
					));
				if (!toolUse) continue;
				this.#seenScriptRows.add(seenKey);
				if (
					scriptUpdatesByUseRowId === this.#scriptUpdatesByUseRowId ||
					scriptUpdateRowIdsByUseRowId === this.#scriptUpdateRowIdsByUseRowId
				) {
					scriptUpdatesByUseRowId = new Map(scriptUpdatesByUseRowId);
					scriptUpdateRowIdsByUseRowId = new Map(scriptUpdateRowIdsByUseRowId);
				}
				scriptUpdatesByUseRowId.set(toolUse.rowId, [
					...(scriptUpdatesByUseRowId.get(toolUse.rowId) ?? []),
					message,
				]);
				scriptUpdateRowIdsByUseRowId.set(toolUse.rowId, [
					...(scriptUpdateRowIdsByUseRowId.get(toolUse.rowId) ?? []),
					row.id,
				]);
				toolUseByResultRowId.set(row.id, toolUse.message);
				continue;
			}
			if (!(message instanceof ToolResultMessage)) continue;
			const scriptContent = parseGarconScriptResultContent(message.content);
			if (scriptContent) {
				const seenKey = `result:${row.id}`;
				if (this.#seenScriptRows.has(seenKey)) continue;
				const pending = scriptUsesByToolId.get(message.toolId);
				const toolUse = pending?.find((candidate) =>
					matchesScriptUse(
						candidate,
						message.toolId,
						scriptContent.requestOrdinal,
						scriptContent.requestViewId,
						binding,
						segment,
					));
				if (!toolUse) continue;
				this.#seenScriptRows.add(seenKey);
				if (toolResultByUseRowId === this.#toolResultByUseRowId) {
					toolResultByUseRowId = new Map(toolResultByUseRowId);
					toolResultRowIdByUseRowId = new Map(toolResultRowIdByUseRowId);
				}
				toolResultByUseRowId.set(toolUse.rowId, message);
				toolResultRowIdByUseRowId.set(toolUse.rowId, row.id);
				toolUseByResultRowId.set(row.id, toolUse.message);
				continue;
			}
			const pending = pendingByToolId.get(message.toolId);
			if (!pending) continue;
			const useIndex = pending.findIndex((candidate) => candidate.message.type !== 'garcon-script-tool-use');
			if (useIndex < 0) continue;
			const [toolUse] = pending.splice(useIndex, 1);
			if (pending.length === 0) pendingByToolId.delete(message.toolId);
			if (toolResultByUseRowId === this.#toolResultByUseRowId) {
				toolResultByUseRowId = new Map(toolResultByUseRowId);
				toolResultRowIdByUseRowId = new Map(toolResultRowIdByUseRowId);
			}
			toolResultByUseRowId.set(toolUse.rowId, message);
			toolResultRowIdByUseRowId.set(toolUse.rowId, row.id);
			toolUseByResultRowId.set(row.id, toolUse.message);
			if (toolUse.permissionWrapperRowId) {
				permissionWrapperRowIdByResultRowId.set(row.id, toolUse.permissionWrapperRowId);
			}
		}
		this.#pendingBindingBoundary = bindingStartOrdinal;
		this.#segment = segment;
		this.#toolResultByUseRowId = toolResultByUseRowId;
		this.#toolResultRowIdByUseRowId = toolResultRowIdByUseRowId;
		this.#scriptUpdatesByUseRowId = scriptUpdatesByUseRowId;
		this.#scriptUpdateRowIdsByUseRowId = scriptUpdateRowIdsByUseRowId;
		return {
			toolResultByUseRowId,
			toolResultRowIdByUseRowId,
			toolUseByResultRowId,
			permissionWrapperRowIdByResultRowId,
			scriptUpdatesByUseRowId,
			scriptUpdateRowIdsByUseRowId,
		};
	}
}

export function buildConversationFeedRenderModel(
	rows: ChatDisplayRow[],
	pairing = new ConversationToolPairing(),
	binding?: ConversationFeedBinding,
): ConversationFeedRenderModel {
	const items: ConversationFeedRenderItem[] = [];
	const toolPairs = pairing.append(rows, binding);
	const scriptRowAliasByRowId = new Map<string, string>();
	for (const [useRowId, result] of toolPairs.toolResultByUseRowId) {
		if (parseGarconScriptResultContent(result.content) === null) continue;
		const resultRowId = toolPairs.toolResultRowIdByUseRowId.get(useRowId);
		if (resultRowId) scriptRowAliasByRowId.set(resultRowId, useRowId);
	}
	for (const [useRowId, updateRowIds] of toolPairs.scriptUpdateRowIdsByUseRowId) {
		for (const updateRowId of updateRowIds) scriptRowAliasByRowId.set(updateRowId, useRowId);
	}
	const duplicate = trailingDiagnosticNoticeDuplicate(rows);
	const permissionTerminalByOccurrence = new Map<string, PermissionTerminalState>();

	for (const [index, row] of rows.entries()) {
		if (row.kind === 'local-notice') {
			items.push({
				kind: 'local-notice',
				id: row.id,
				notice: row,
				index,
				...(duplicate?.noticeId === row.id ? { duplicateOfRowId: duplicate.messageRowId } : {}),
			});
			continue;
		}

		const message = row.message;

		if (message instanceof PermissionResolvedMessage) {
			const terminal: PermissionTerminalState = {
				permissionOccurrenceId: message.permissionOccurrenceId,
				state: 'resolved',
				allowed: message.allowed,
			};
			if (message.questionResponse?.outcome === 'answered') {
				const selections = new Map<string, string[]>();
				const texts = new Map<string, string>();
				for (const answer of message.questionResponse.answers) {
					selections.set(answer.questionId, answer.selectedOptionIds);
					if (answer.text !== undefined) texts.set(answer.questionId, answer.text);
				}
				terminal.selectedQuestionOptions = Object.fromEntries(selections);
				terminal.questionTextAnswers = Object.fromEntries(texts);
			}
			permissionTerminalByOccurrence.set(message.permissionOccurrenceId, terminal);
		} else if (message instanceof PermissionCancelledMessage) {
			permissionTerminalByOccurrence.set(message.permissionOccurrenceId, {
				permissionOccurrenceId: message.permissionOccurrenceId,
				state: 'cancelled',
				reason: message.reason,
			});
		} else if (message instanceof PermissionExpiredMessage) {
			permissionTerminalByOccurrence.set(message.permissionOccurrenceId, {
				permissionOccurrenceId: message.permissionOccurrenceId,
				state: 'cancelled',
				reason: 'expired',
			});
		}

		items.push({
			kind: 'message',
			id: row.id,
			message,
			index,
			ordinal: row.ordinal,
			...(row.inputStatus ? { inputStatus: row.inputStatus } : {}),
			...(message instanceof ToolResultMessage
				? {
						pairedToolUse: toolPairs.toolUseByResultRowId.get(row.id),
						permissionWrapperRowId: toolPairs.permissionWrapperRowIdByResultRowId.get(row.id),
					}
				: message instanceof GarconScriptUpdateMessage
					? { pairedToolUse: toolPairs.toolUseByResultRowId.get(row.id) }
					: {}),
		});
	}

	return {
		items: projectCommandOutputs(items),
		toolResultByUseRowId: toolPairs.toolResultByUseRowId,
		toolResultRowIdByUseRowId: toolPairs.toolResultRowIdByUseRowId,
		scriptUpdatesByUseRowId: toolPairs.scriptUpdatesByUseRowId,
		scriptUpdateRowIdsByUseRowId: toolPairs.scriptUpdateRowIdsByUseRowId,
		scriptRowAliasByRowId,
		permissionTerminalByOccurrence,
	};
}

function projectCommandOutputs(items: ConversationFeedRenderItem[]): ConversationFeedRenderItem[] {
	const output = projectCommandOutput(items.map(item => item.kind === 'message' ? item.message : null));
	for (const [index, message] of output) {
		const item = items[index];
		if (item.kind !== 'message') continue;
		item.message = message;
	}
	return items;
}

export function visiblePendingPermissionRequests(
	rows: ChatDisplayRow[],
	pendingPermissionRequests: readonly PendingPermissionRequest[],
): PendingPermissionRequest[] {
	if (pendingPermissionRequests.length === 0) return [];
	const renderedPermissionOccurrences = new Set<string>();
	const renderedExitPlanOccurrences = new Set<string>();
	const terminalPermissionOccurrences = new Set<string>();

	for (const row of rows) {
		if (row.kind !== 'message') continue;
		if (row.message instanceof PermissionRequestMessage) {
			renderedPermissionOccurrences.add(row.message.permissionOccurrenceId);
		}
		if (row.message.type === 'exit-plan-mode-tool-use') {
			renderedExitPlanOccurrences.add(`plan-exit-${row.message.toolId}`);
		}
		if (
			row.message instanceof PermissionResolvedMessage ||
			row.message instanceof PermissionCancelledMessage ||
			row.message instanceof PermissionExpiredMessage
		) {
			terminalPermissionOccurrences.add(row.message.permissionOccurrenceId);
		}
	}

	const visiblePermissionOccurrences = new Set<string>();
	return pendingPermissionRequests.filter((request) => {
		const occurrence = request.permissionOccurrenceId;
		if (renderedPermissionOccurrences.has(occurrence)) return false;
		if (renderedExitPlanOccurrences.has(occurrence)) return false;
		if (terminalPermissionOccurrences.has(occurrence)) return false;
		if (visiblePermissionOccurrences.has(occurrence)) return false;
		visiblePermissionOccurrences.add(occurrence);
		return true;
	});
}
