import { untrack } from 'svelte';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import {
	EmptyWorkspaceLandingController,
	type EmptyWorkspaceLandingSnapshot,
} from './empty-workspace-landing-controller.js';

interface EmptyWorkspaceLandingBindingOptions {
	readonly sessions: Pick<
		ChatSessionsStore,
		'chatListStatus' | 'chatListError' | 'orderedChats' | 'workflowRuns'
	>;
	readonly shell: Pick<
		AppShellStore,
		| 'newChatDialogOpen'
		| 'showSettings'
		| 'showOnboardingWizard'
		| 'showPreambles'
		| 'showSnippets'
		| 'showScheduledPrompts'
		| 'scheduledPromptEditor'
		| 'chatPreambleSelectionTarget'
	>;
	readonly workflows: Pick<WorkflowWorkspace, 'libraryOpen'>;
	readonly transientLayers: Pick<TransientLayerRegistry, 'makesMainInert'>;
	openNewChat(): void;
	getNavigation(): Pick<EmptyWorkspaceLandingSnapshot, 'isBareRoute' | 'hasNavigationTarget'>;
}

export function bindEmptyWorkspaceLanding(options: EmptyWorkspaceLandingBindingOptions): void {
	const controller = new EmptyWorkspaceLandingController(() => options.openNewChat());
	$effect(() => {
		const { sessions, shell, workflows } = options;
		const snapshot: EmptyWorkspaceLandingSnapshot = {
			chatListStatus: sessions.chatListStatus,
			chatListError: sessions.chatListError,
			conversationCount: sessions.orderedChats.length + sessions.workflowRuns.length,
			...options.getNavigation(),
			newChatDialogOpen: shell.newChatDialogOpen,
			anotherDialogOpen: Boolean(
				options.transientLayers.makesMainInert ||
					workflows.libraryOpen ||
					shell.showSettings ||
					shell.showOnboardingWizard ||
					shell.showPreambles ||
					shell.showSnippets ||
					shell.showScheduledPrompts ||
					shell.scheduledPromptEditor ||
					shell.chatPreambleSelectionTarget,
			),
		};
		untrack(() => controller.observe(snapshot));
	});
}
