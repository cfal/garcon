import type { GarconScriptUpdateMessage, ToolUseChatMessage } from '$shared/chat-types';

export const HIDEABLE_TOOL_GROUPS = [
	{
		id: 'bash',
		toolTypes: ['bash-tool-use', 'write-stdin-tool-use', 'claude-monitor-tool-use', 'fx-shell-tool-use', 'fx-monitor-tool-use'],
	},
	{
		id: 'exec',
		toolTypes: ['exec-tool-use', 'wait-tool-use'],
	},
	{
		id: 'file-reads',
		toolTypes: ['read-tool-use', 'list-tool-use', 'grep-tool-use', 'glob-tool-use'],
	},
	{
		id: 'file-changes',
		toolTypes: ['edit-tool-use', 'write-tool-use', 'apply-patch-tool-use'],
	},
	{
		id: 'web',
		toolTypes: ['web-search-tool-use', 'web-fetch-tool-use'],
	},
	{
		id: 'tasks',
		toolTypes: [
			'todo-write-tool-use',
			'todo-read-tool-use',
			'task-tool-use',
			'background-task-tool-use',
			'schedule-tool-use',
			'agent-message-tool-use',
			'codex-subagent-tool-use',
			'fx-subagent-tool-use',
			'update-plan-tool-use',
			'enter-plan-mode-tool-use',
			'antigravity-enter-plan-mode-tool-use',
			'antigravity-exit-plan-mode-tool-use',
			'cursor-create-plan-tool-use',
			'amp-task-list-tool-use',
			'amp-handoff-tool-use',
		],
	},
	{
		id: 'garcon-script',
		toolTypes: ['garcon-script-tool-use', 'garcon-script-update'],
	},
	{
		id: 'provider',
		toolTypes: [
			'amp-finder-tool-use',
			'amp-oracle-tool-use',
			'amp-librarian-tool-use',
			'amp-skill-tool-use',
			'amp-mermaid-tool-use',
			'amp-look-at-tool-use',
			'amp-find-thread-tool-use',
			'amp-read-thread-tool-use',
			'fx-vision-tool-use',
			'fx-install-skill-tool-use',
			'opencode-wait-tool-use',
			'opencode-cancel-tool-use',
			'external-tool-use',
			'mcp-tool-use',
			'pi-tool-search-tool-use',
			'claude-tool-search-tool-use',
		],
	},
] as const satisfies readonly {
	readonly id: string;
	readonly toolTypes: readonly (ToolUseChatMessage['type'] | GarconScriptUpdateMessage['type'])[];
}[];

export type HideableToolType = (typeof HIDEABLE_TOOL_GROUPS)[number]['toolTypes'][number];

export function normalizeHiddenToolTypes(value: unknown): HideableToolType[] {
	if (!Array.isArray(value)) return [];
	const selected = new Set(value.filter((entry): entry is string => typeof entry === 'string'));
	return HIDEABLE_TOOL_GROUPS.flatMap((group) =>
		group.toolTypes.some((toolType) => selected.has(toolType)) ? [...group.toolTypes] : [],
	);
}
