import type { ChatViewSurfaceId } from '$lib/workspace/surface-types.js';
import type { ConversationPanelActions } from '../conversation-panel-actions.js';

export function recordingPanelActions(
	record: (action: string) => void,
): ConversationPanelActions {
	const call = (action: string) => (surfaceId: ChatViewSurfaceId, chatId: string) => {
		record(`${surfaceId}:${chatId}:${action}`);
	};
	const callAsync = (action: string) => async (surfaceId: ChatViewSurfaceId, chatId: string) => {
		call(action)(surfaceId, chatId);
	};
	return {
		selectDelegate: call('select-delegate'),
		reload: call('reload'),
		decidePermission: call('permission'),
		exitPlanMode: call('plan'),
		fork: call('fork'),
		clearBefore: call('clear-before'),
		appendToDraft: (surfaceId, chatId, block) => {
			record(`${surfaceId}:${chatId}:append-draft:${block}`);
		},
		generateTitle: callAsync('title'),
		interruptQueue: callAsync('interrupt'),
		steerQueue: callAsync('steer'),
		pauseQueue: callAsync('pause'),
		resumeQueue: callAsync('resume'),
		reportQueueControlError: call('queue-error'),
		editQueue: call('edit-queue'),
		moveQueue: callAsync('move-queue'),
		deleteQueue: callAsync('delete-queue'),
		stop: callAsync('stop'),
		openCommit: call('commit'),
		chooseProjectFolder: call('project-path'),
		toggleBranch: callAsync('toggle-branch'),
		closeBranch: call('close-branch'),
		createBranch: call('create-branch'),
		switchBranch: callAsync('switch-branch'),
		searchBranches: call('search-branch'),
		sortBranches: call('sort-branch'),
		closeSwitchBranchDialog: call('close-switch-branch'),
	};
}
