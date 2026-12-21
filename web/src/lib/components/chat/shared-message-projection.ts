import {
	GarconScriptToolUseMessage,
	ToolResultMessage,
	parseChatMessage,
	parseGarconScriptResultContent,
	type ChatMessage,
	type GarconScriptUpdateMessage,
	type ScriptResultContent,
	type ScriptSource,
	type ToolUseChatMessage,
} from '$shared/chat-types';
import { projectCommandOutput } from '$shared/command-output-projection.js';
import { commandResultPresentation } from '$lib/chat/transcript/command-result-presentation.js';
import { ConversationToolPairing, shouldRenderPairedToolResult } from '$lib/chat/transcript/conversation-feed-items.js';

export interface SharedMessageEntry {
	index: number;
	message: ChatMessage;
}

export type SharedRenderEntry =
	| { kind: 'message'; index: number; message: ChatMessage; pairedTool?: ToolUseChatMessage }
	| { kind: 'script-result'; index: number; message: ChatMessage; result: ScriptResultContent }
	| { kind: 'script-update'; index: number; message: GarconScriptUpdateMessage };

export function parseSharedMessages(rawMessages: unknown[], start: number): SharedMessageEntry[] {
	const entries: SharedMessageEntry[] = [];
	rawMessages.forEach((raw, offset) => {
		try {
			const message = parseChatMessage(raw);
			if (message) entries.push({ index: start + offset, message });
		} catch {
		}
	});
	return entries;
}

function sharesResult(tool: ToolUseChatMessage): boolean {
	return tool.type === 'schedule-tool-use'
		|| tool.type === 'antigravity-enter-plan-mode-tool-use'
		|| tool.type === 'antigravity-exit-plan-mode-tool-use';
}

function isScriptEvidence(message: ChatMessage): boolean {
	return message.type === 'garcon-script-tool-use'
		|| message.type === 'garcon-script-update'
		|| (message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null);
}

function sharedScriptSource(source: ScriptSource): ScriptSource {
	return 'unavailable' in source ? source : { unavailable: 'redacted' };
}

function sharedMessage(message: ChatMessage): ChatMessage {
	if (message.type !== 'garcon-script-tool-use') return message;
	const source = sharedScriptSource(message.source);
	if (source === message.source) return message;
	return new GarconScriptToolUseMessage(message.timestamp, message.toolId, source, message.kind);
}

function withoutExecutor(result: ScriptResultContent): ScriptResultContent {
	if (result.executorId === undefined) return result;
	const { executorId: _executorId, ...safe } = result;
	return safe;
}

export function projectSharedMessages(entries: SharedMessageEntry[], frozenMessageCount: number): SharedRenderEntry[] {
	const output = projectCommandOutput(entries.map(entry => entry.message));
	const bindingStart = frozenMessageCount ? frozenMessageCount + 1 : undefined;
	const rows = entries
		.filter(({ message }) => !isScriptEvidence(message))
		.map(({ index, message }) => ({
			kind: 'message' as const, id: String(index), ordinal: index + 1, message,
		}));
	const pairs = new ConversationToolPairing().append(rows, {
		chatId: 'shared-chat',
		transcriptViewId: 'shared-view',
		bindingStartOrdinal: bindingStart,
	});
	const rendered: SharedRenderEntry[] = [];
	for (const [offset, entry] of entries.entries()) {
		const message = output.get(offset) ?? entry.message;
		if (message.type === 'command-result' && commandResultPresentation(message.result) === 'hidden') continue;
		if (message.type === 'tool-result') {
			const scriptResult = parseGarconScriptResultContent(message.content);
			if (scriptResult) {
				const result = withoutExecutor(scriptResult);
				rendered.push({
					kind: 'script-result',
					index: entry.index,
					message: new ToolResultMessage(message.timestamp, message.toolId, { ...result }, message.isError, message.primaryTextItems),
					result,
				});
				continue;
			}
			const tool = pairs.toolUseByResultRowId.get(String(entry.index));
			if (tool && sharesResult(tool) && shouldRenderPairedToolResult(tool, message)) {
				rendered.push({ kind: 'message', ...entry, message, pairedTool: tool });
			}
			continue;
		}
		if (message.type === 'garcon-script-update') {
			rendered.push({ kind: 'script-update', index: entry.index, message });
			continue;
		}
		rendered.push({ kind: 'message', ...entry, message: sharedMessage(message) });
	}
	return rendered;
}
