import { createContext } from 'svelte';
import type { WorkflowRunCommand, WorkflowSidebarRun } from '$shared/workflow-types';

type Action = 'archive' | 'stop' | 'delete' | 'branch';
export interface Confirmation {
	action: Action;
	command: WorkflowRunCommand;
	runName: string;
	chats: ReadonlyMap<string, string>;
}

export const [getRunConfirmation, setRunConfirmation] =
	createContext<(request: Confirmation) => void>();

export function runActions(run: WorkflowSidebarRun) {
	const active = ['running', 'needs-attention', 'awaiting-decision'].includes(run.status);
	const canDelete = !active && !run.hasUnresolvedAttempts;
	return {
		stop: active,
		archive:
			!active &&
			!run.isArchived &&
			(run.status === 'abandoned' ? run.attention.running === 0 : !run.hasUnresolvedAttempts),
		delete: canDelete,
		branch: canDelete && run.ownedChatIds.length > 0,
	};
}
