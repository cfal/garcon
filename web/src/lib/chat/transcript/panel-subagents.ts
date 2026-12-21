import { UserMessage } from '$shared/chat-types';
import type { ActiveTranscriptState } from './active-transcript-state.svelte.js';
import {
	buildSubagentEntries,
	subagentToolAnchorId,
	type SubagentManagementEntry,
} from './subagent-management.js';

export function panelSubagents(
	transcript: Pick<ActiveTranscriptState, 'rowIndex' | 'visibleOptimisticInputs'>,
	isProcessing: boolean,
): SubagentManagementEntry[] {
	const index = transcript.rowIndex;
	if (!index.hasSubagentEvents) return [];
	const optimistic = transcript.visibleOptimisticInputs;
	const messages =
		optimistic.length === 0
			? index.subagentMessages
			: [
					...index.subagentMessages,
					...optimistic.map((input) => new UserMessage(input.createdAt, input.content)),
				];
	return buildSubagentEntries(messages, isProcessing ? 'running' : 'idle');
}

export function revealPanelSubagentTool(
	transcript: ActiveTranscriptState,
	anchorId: string,
): boolean {
	if (!transcript.hasEarlierRowsToReveal) return false;
	const alreadyVisible = transcript.visibleRows.some(
		(row) =>
			row.kind === 'message' &&
			row.message.type === 'codex-subagent-tool-use' &&
			subagentToolAnchorId(row.message.toolId) === anchorId,
	);
	if (alreadyVisible) return false;
	transcript.revealAllLoadedMessages();
	return true;
}
