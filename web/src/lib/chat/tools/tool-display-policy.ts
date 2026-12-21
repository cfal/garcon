import type { ToolPayload, ToolDisplayRule, ToolResultDisplayRule } from '$lib/chat/tools/tool-display-contract.js';
import type { ToolUseChatMessage } from '$shared/chat-types';
import { isRecord } from '$shared/json';
import { isEmptyToolResult } from '$shared/tool-result-content';
import { reportedResultProps } from '$lib/chat/tools/tool-display-presenters.js';
import * as m from '$lib/paraglide/messages.js';

const FAILED_RESULT_RULE: ToolResultDisplayRule = {
	mode: 'collapsible',
	defaultOpen: false,
	contentKind: 'text',
	title: () => m.chat_message_error(),
	getContentProps: reportedResultProps,
};

function hasEmptyRequiredInput(tool: ToolUseChatMessage | undefined): boolean {
	switch (tool?.type) {
		case 'bash-tool-use':
			return tool.command === '';
		case 'glob-tool-use':
		case 'grep-tool-use':
			return tool.pattern === '';
		case 'web-fetch-tool-use':
			return tool.url === '';
		case 'web-search-tool-use':
		case 'claude-tool-search-tool-use':
			return tool.query === '';
		case 'claude-monitor-tool-use':
			return tool.description === '';
		case 'fx-shell-tool-use':
			return tool.sessionId === '';
		case 'fx-monitor-tool-use':
			return (tool.action === 'start' && !tool.command) || (tool.action === 'stop' && !tool.id);
		case 'fx-subagent-tool-use':
			switch (tool.action) {
				case 'message':
					return !tool.agent || !tool.message;
				case 'close':
					return !tool.agent && !tool.agents?.length;
				case 'stop':
				case 'approve':
				case 'deny':
					return !tool.agent;
				default:
					return false;
			}
		case 'fx-vision-tool-use':
			return tool.focus === '' || (!tool.imageIds?.length && !tool.paths?.length);
		case 'fx-install-skill-tool-use':
			return tool.source === '';
		case 'exec-tool-use':
			return tool.code === '';
		case 'garcon-script-tool-use':
			return !('unavailable' in tool.source) && tool.source.code === '';
		case 'read-tool-use':
		case 'write-tool-use':
		case 'edit-tool-use':
			return tool.filePath === '';
		default:
			return false;
	}
}

export function resolveToolResultDisplayRule(
	rule: ToolDisplayRule,
	toolResult: ToolPayload | null | undefined,
	tool?: ToolUseChatMessage,
): ToolResultDisplayRule | undefined {
	const result = rule.result;
	if (!toolResult) return result;
	const content = toolResult.content;
	if (toolResult.isError === true) {
		if (!result?.reportsStatus) return hasEmptyRequiredInput(tool) ? FAILED_RESULT_RULE : result;
		const status = isRecord(content) ? content.status : undefined;
		return {
			...FAILED_RESULT_RULE,
			getContentProps: result.getContentProps ?? reportedResultProps,
			title: typeof status === 'string' && status ? `${m.chat_message_error()}: ${status}` : FAILED_RESULT_RULE.title,
		};
	}
	if (result?.mode !== 'collapsible') return result;
	if (result.contentKind === 'todoList' && isRecord(content) && Array.isArray(content.items) && content.items.length === 0) return result;
	return isEmptyToolResult(content) ? undefined : result;
}

export function shouldRenderToolResult(
	rule: ToolDisplayRule,
	toolResult: ToolPayload | null | undefined,
	tool?: ToolUseChatMessage,
): boolean {
	const result = resolveToolResultDisplayRule(rule, toolResult, tool);
	if (!result || result.hidden) return false;
	if (result.hideOnSuccess && toolResult && !toolResult.isError) return false;
	const mode = result.mode;
	return mode === 'inline' || mode === 'collapsible';
}

export function resolveDisplayRule(
	registry: Record<string, ToolDisplayRule>,
	toolType: string,
): ToolDisplayRule {
	return registry[toolType] || registry.default;
}
