import { createContext } from 'svelte';
import type { WorkflowRunCommand, WorkflowSidebarRun } from '$shared/workflow-types';

export type RunAction = 'archive' | 'delete' | 'rename';
export interface RunActionConfirmation {
	action: RunAction;
	command: WorkflowRunCommand;
	runName: string;
	chats: ReadonlyMap<string, string>;
}
export interface RunDetailsRequest {
	action: 'details';
	runId: string;
	returnFocusTo: HTMLElement | null;
}
export type Confirmation = RunActionConfirmation | RunDetailsRequest;

export const [getRunConfirmation, setRunConfirmation] =
	createContext<(request: Confirmation) => void>();

export function runActions(run: WorkflowSidebarRun) {
	const active = ['running', 'needs-attention', 'awaiting-decision'].includes(run.status);
	const canDelete = !active && !run.hasUnresolvedAttempts;
	return {
		archive:
			!active &&
			!run.isArchived &&
			(run.status === 'abandoned' ? run.attention.running === 0 : !run.hasUnresolvedAttempts),
		delete: canDelete,
		rename: true,
	};
}
