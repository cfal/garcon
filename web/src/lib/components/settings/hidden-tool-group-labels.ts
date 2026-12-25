import * as m from '$lib/paraglide/messages.js';
import type { HIDEABLE_TOOL_GROUPS } from '$lib/chat/tools/hideable-tool-groups.js';

type HideableToolGroupId = (typeof HIDEABLE_TOOL_GROUPS)[number]['id'];

const HIDEABLE_TOOL_GROUP_LABELS: Record<HideableToolGroupId, () => string> = {
	bash: m.settings_chat_hidden_tool_bash,
	exec: m.settings_chat_hidden_tool_exec,
	'file-reads': m.settings_chat_hidden_tool_file_reads,
	'file-changes': m.settings_chat_hidden_tool_file_changes,
	web: m.settings_chat_hidden_tool_web,
	tasks: m.settings_chat_hidden_tool_tasks,
	provider: m.settings_chat_hidden_tool_provider,
	'garcon-script': m.settings_hidden_tool_garcon_script,
};

export function hideableToolGroupLabel(id: HideableToolGroupId): string {
	return HIDEABLE_TOOL_GROUP_LABELS[id]();
}
