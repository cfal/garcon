import * as m from '$lib/paraglide/messages.js';
import type {
	CodexSubagentDetails,
	CodexSubagentInputItem,
	CodexSubagentState,
	CodexSubagentToolUseMessage,
	ToolUseChatMessage,
} from '$shared/chat-types';
import type { ToolDisplayRuleFor, ToolMessageInput } from './tool-display-contract.js';
import { extractContentString, truncate } from './tool-display-presenters.js';

function appendDetailLine(lines: string[], label: string, value: string | undefined): void {
	if (!value) return;
	lines.push(
		value.includes('\n') || value.startsWith('- ')
			? `**${label}:**\n${value}`
			: `**${label}:** ${value}`,
	);
}

function codexSubagentActionLabel(action: string): string {
	switch (action) {
		case 'spawn_agent':
			return 'Spawn agent';
		case 'send_input':
		case 'send_message':
			return 'Send message';
		case 'followup_task':
			return 'Follow-up task';
		case 'wait_agent':
			return 'Wait for agent';
		case 'interrupt_agent':
			return 'Interrupt agent';
		case 'list_agents':
			return 'List agents';
		case 'close_agent':
			return 'Close agent';
		case 'resume_agent':
			return 'Resume agent';
		case 'agent_status':
			return 'Agent status';
		default:
			return 'Subagent';
	}
}

type CodexSubagentInput = ToolMessageInput<CodexSubagentToolUseMessage>;

function codexSubagentDetails(input: CodexSubagentInput): CodexSubagentDetails {
	const details = input.details;
	return details && typeof details === 'object' && !Array.isArray(details) ? details : {};
}

function codexSubagentTitle(input: CodexSubagentInput): string {
	const action = input.action ?? '';
	const details = codexSubagentDetails(input);
	const label = codexSubagentActionLabel(action);
	const primary = (details.taskName ?? details.message ?? details.target ?? '').trim();
	return primary ? `${label}: ${truncate(primary, 80)}` : label;
}

function codexSubagentItemsMarkdown(value: CodexSubagentInputItem[] | undefined): string | undefined {
	if (!Array.isArray(value)) return undefined;
	const lines = value
		.map((item) => (item.text ?? item.path ?? item.name ?? item.type ?? '').trim())
		.filter(Boolean)
		.map((item) => `- ${item}`);
	return lines.length > 0 ? lines.join('\n') : undefined;
}

function codexSubagentStatesMarkdown(
	value: Record<string, CodexSubagentState> | undefined,
): string | undefined {
	if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
	const lines = Object.entries(value)
		.map(([target, agentState]) => {
			const status = agentState.status;
			const message = (agentState.message ?? '').trim();
			return status ? `- ${target}: ${status}${message ? ` — ${message}` : ''}` : '';
		})
		.filter(Boolean);
	return lines.length > 0 ? lines.join('\n') : undefined;
}

function codexSubagentMarkdown(input: CodexSubagentInput): string {
	const action = input.action ?? '';
	const details = codexSubagentDetails(input);
	const lines: string[] = [];
	appendDetailLine(lines, 'Action', codexSubagentActionLabel(action));
	appendDetailLine(lines, 'Task', details.taskName);
	appendDetailLine(lines, 'Target', details.target);
	appendDetailLine(
		lines,
		'Targets',
		Array.isArray(details.targets) ? details.targets.filter(Boolean).join(', ') : undefined,
	);
	appendDetailLine(lines, 'Message', details.message);
	appendDetailLine(lines, 'Agent type', details.agentType);
	appendDetailLine(lines, 'Model', details.model);
	appendDetailLine(lines, 'Reasoning', details.reasoningEffort);
	appendDetailLine(lines, 'Service tier', details.serviceTier);
	appendDetailLine(lines, 'Fork turns', details.forkTurns);
	appendDetailLine(
		lines,
		'Timeout',
		typeof details.timeoutMs === 'number' ? `${details.timeoutMs} ms` : undefined,
	);
	appendDetailLine(lines, 'Path prefix', details.pathPrefix);
	appendDetailLine(lines, 'Items', codexSubagentItemsMarkdown(details.items));
	appendDetailLine(lines, 'States', codexSubagentStatesMarkdown(details.agentStates));
	return lines.join('\n\n');
}

export const CODEX_TOOL_DISPLAY_RULES = {
	'codex-subagent-tool-use': {
		input: {
			mode: 'collapsible',
			label: 'Subagent',
			title: codexSubagentTitle,
			defaultOpen: true,
			contentKind: 'markdown',
			getContentProps: (input) => ({
				content: codexSubagentMarkdown(input),
			}),
			colorScheme: {
				border: 'border-status-info-border',
			},
		},
		result: {
			mode: 'collapsible',
			title: 'Subagent result',
			defaultOpen: true,
			contentKind: 'markdown',
			getContentProps: (result) => ({
				content: extractContentString(result?.content) || m.chat_tool_no_response(),
			}),
		},
	},
} satisfies { [K in Extract<ToolUseChatMessage['type'], `codex-${string}`>]: ToolDisplayRuleFor<K> };
