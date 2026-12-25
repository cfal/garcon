import * as m from '$lib/paraglide/messages.js';
import type { ToolUseChatMessage } from '$shared/chat-types';
import type { ToolDisplayRuleFor } from './tool-display-contract.js';
import { extractContentString, truncate } from './tool-display-presenters.js';

export const AMP_TOOL_DISPLAY_RULES = {
	'amp-finder-tool-use': {
		input: {
			mode: 'inline',
			label: 'Search',
			getValue: (input) => input.query ?? '',
			action: 'jumpToResult',
			colorScheme: {
				border: 'border-status-neutral-border',
			},
		},
		result: {
			mode: 'collapsible',
			defaultOpen: false,
			contentKind: 'markdown',
			getContentProps: (result) => ({
				content: extractContentString(result?.content),
			}),
		},
	},

	'amp-oracle-tool-use': {
		input: {
			mode: 'collapsible',
			label: 'Oracle',
			title: (input) =>
				m.chat_tool_oracle_title({
					task: truncate(input.task || m.chat_tool_analyzing(), 80),
				}),
			defaultOpen: false,
			contentKind: 'markdown',
			getContentProps: (input) => {
				const parts: string[] = [];
				if (input.task) parts.push(m.chat_tool_field_task({ task: input.task }));
				if (input.context) {
					parts.push(m.chat_tool_field_context({ context: input.context }));
				}
				if (Array.isArray(input.files) && input.files.length > 0) {
					parts.push(
						m.chat_tool_field_files({
							files: input.files.map((file) => `- ${file}`).join('\n'),
						}),
					);
				}
				return { content: parts.join('\n\n') };
			},
		},
		result: {
			mode: 'collapsible',
			defaultOpen: true,
			title: () => m.chat_tool_oracle_response(),
			contentKind: 'markdown',
			getContentProps: (result) => ({
				content: extractContentString(result?.content),
			}),
		},
	},

	'amp-librarian-tool-use': {
		input: {
			mode: 'collapsible',
			label: 'Librarian',
			title: (input) =>
				m.chat_tool_librarian_title({
					query: truncate(input.query || m.chat_tool_exploring(), 80),
				}),
			defaultOpen: false,
			contentKind: 'markdown',
			getContentProps: (input) => {
				const parts: string[] = [];
				if (input.query) parts.push(m.chat_tool_field_query({ query: input.query }));
				if (input.context) {
					parts.push(m.chat_tool_field_context({ context: input.context }));
				}
				return { content: parts.join('\n\n') };
			},
		},
		result: {
			mode: 'collapsible',
			defaultOpen: true,
			title: () => m.chat_tool_librarian_response(),
			contentKind: 'markdown',
			getContentProps: (result) => ({
				content: extractContentString(result?.content),
			}),
		},
	},

	'amp-skill-tool-use': {
		input: {
			mode: 'inline',
			label: 'Skill',
			getValue: (input) => input.name ?? '',
			action: 'none',
			colorScheme: {
				border: 'border-status-info-border',
			},
		},
		result: {
			hidden: true,
		},
	},

	'amp-mermaid-tool-use': {
		input: {
			mode: 'inline',
			label: 'Diagram',
			getValue: () => m.chat_tool_rendering(),
			action: 'none',
			colorScheme: {
				primary: 'text-muted-foreground',
				border: 'border-status-neutral-border',
			},
		},
		result: {
			hidden: true,
		},
	},

	'amp-handoff-tool-use': {
		input: {
			mode: 'inline',
			label: 'Handoff',
			getValue: (input) => truncate(input.goal ?? '', 60),
			action: 'none',
			colorScheme: {
				primary: 'text-foreground',
				border: 'border-status-info-border',
			},
		},
		result: {
			hidden: true,
		},
	},

	'amp-look-at-tool-use': {
		input: {
			mode: 'inline',
			label: 'Analyze',
			getValue: (input) => {
				const path = input.path ?? '';
				return path.split('/').pop() || path;
			},
			getSecondary: (input) => truncate(input.objective ?? '', 60),
			action: 'none',
			colorScheme: {
				primary: 'text-foreground',
				border: 'border-border',
			},
		},
		result: {
			hidden: true,
		},
	},

	'amp-find-thread-tool-use': {
		input: {
			mode: 'inline',
			label: 'Threads',
			getValue: (input) => truncate(input.query ?? '', 60),
			action: 'none',
			colorScheme: {
				primary: 'text-foreground',
				border: 'border-status-neutral-border',
			},
		},
		result: {
			mode: 'collapsible',
			defaultOpen: false,
			contentKind: 'text',
			getContentProps: (result) => ({
				content: extractContentString(result?.content),
				format: 'plain',
			}),
		},
	},

	'amp-read-thread-tool-use': {
		input: {
			mode: 'inline',
			label: 'Thread',
			getValue: (input) => input.threadId ?? 'reading',
			getSecondary: (input) => truncate(input.goal ?? '', 60),
			action: 'none',
			colorScheme: {
				primary: 'text-foreground',
				border: 'border-status-neutral-border',
			},
		},
		result: {
			mode: 'collapsible',
			defaultOpen: false,
			contentKind: 'markdown',
			getContentProps: (result) => ({
				content: extractContentString(result?.content),
			}),
		},
	},

	'amp-task-list-tool-use': {
		input: {
			mode: 'inline',
			label: 'Tasks',
			getValue: (input) => {
				const action = input.action ?? '';
				if (action === 'create') {
					return m.chat_tool_task_creating({ title: input.title || m.chat_tool_task() });
				}
				if (action === 'update') {
					return m.chat_tool_task_updating({ taskId: input.taskId || '' });
				}
				if (action === 'get') {
					return m.chat_tool_task_fetching({ taskId: input.taskId || '' });
				}
				if (action === 'delete') {
					return m.chat_tool_task_deleting({ taskId: input.taskId || '' });
				}
				return m.chat_tool_task_listing();
			},
			action: 'none',
			colorScheme: {
				border: 'border-status-info-border',
			},
		},
		result: {
			mode: 'collapsible',
			defaultOpen: false,
			contentKind: 'text',
			getContentProps: (result) => ({
				content: extractContentString(result?.content),
			}),
		},
	},
} satisfies { [K in Extract<ToolUseChatMessage['type'], `amp-${string}`>]: ToolDisplayRuleFor<K> };
