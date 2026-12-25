<script lang="ts">
	import { untrack } from 'svelte';
	import type { GitCompareSurfaceController } from '$lib/git/review/git-compare-surface.svelte.js';
	import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
	import {
		createGitPanelEditorAction,
		observeGitPanelInvalidation,
	} from './git-panel-actions.svelte.js';
	import { getLocalSettings, getTransientLayers, getWorkspaceCoordinator } from '$lib/context';
	import { singletonSurfaceId, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import { startGitFreshnessPolling } from './git-freshness-polling';
	import GitRefreshToolbar from './GitRefreshToolbar.svelte';
	import GitProjectContent from './GitProjectContent.svelte';
	import GitComparisonDialog from './GitComparisonDialog.svelte';
	import GitComparisonScreen from './GitComparisonScreen.svelte';

	let {
		controller,
		presentation,
		visible = true,
		onAppendToChatDraft,
	}: {
		controller: GitCompareSurfaceController;
		presentation: WorkspaceWindowId | 'mobile';
		visible?: boolean;
		onAppendToChatDraft?: ChatDraftAppend;
	} = $props();

	const workspace = getWorkspaceCoordinator();
	const localSettings = getLocalSettings();
	const transientLayers = getTransientLayers();
	const comparison = $derived(controller.comparison);
	const presentationVisible = $derived(
		visible && controller.presentationVisible && !controller.target.projectIdentityPending,
	);
	const projectPath = $derived(controller.target.activeProjectPath);
	const activeTarget = $derived(controller.target.activeTarget ?? controller.target.fallbackTarget);
	const diffFontSize = $derived(Number.parseInt(localSettings.gitDiffFontSize, 10) || 12);
	const closeDisabled = $derived(
		workspace.isSurfaceCloseBlocked(singletonSurfaceId('git-compare')),
	);

	$effect(() => {
		const target = activeTarget;
		if (!presentationVisible || !target) return;
		return startGitFreshnessPolling({
			projectPath: target.projectPath,
			checkFreshness: () => {
				untrack(() => void comparison.checkFreshness(target));
			},
		});
	});

	observeGitPanelInvalidation(
		() => presentationVisible,
		() => controller,
	);

	function editComparison(): void {
		if (!controller.target.canChangeTarget) return;
		if (projectPath) void controller.target.branches.fetchRefs(projectPath);
		transientLayers.open('main-inert', () => comparison.editComparison());
	}

	function refreshComparison(): void {
		if (!controller.target.canChangeTarget) return;
		if (activeTarget) void comparison.refresh(activeTarget);
	}

	const openInEditor = createGitPanelEditorAction({
		projectPath: () => projectPath,
		target: () => activeTarget,
		presentation: () => presentation,
		reviewRepoRoot: () => comparison.snapshot?.repoRoot,
	});
</script>

<div class="relative flex h-full min-h-0 flex-col bg-background">
	<GitRefreshToolbar
		target={controller.target}
		{presentation}
		refreshing={controller.isLoading}
		onRefresh={refreshComparison}
		onClose={() => void workspace.closeSurface(singletonSurfaceId('git-compare'))}
		{closeDisabled}
	/>
	<GitProjectContent
		selection={controller.target.projectSelection}
		ready={!controller.target.projectIdentityPending &&
			controller.target.identity === controller.target.appliedIdentity}
	>
		<GitComparisonScreen
			{comparison}
			isLoading={controller.isLoading}
			{presentation}
			active={presentationVisible}
			fontSize={diffFontSize}
			onEdit={editComparison}
			onRefresh={refreshComparison}
			onOpenInEditor={openInEditor}
			{onAppendToChatDraft}
			onOpenChat={() => void workspace.focusChat()}
		/>

		{#if comparison.dialogOpen}
			<GitComparisonDialog
				{comparison}
				refs={controller.target.branches.refs}
				isLoadingRefs={controller.target.branches.isLoadingBranches}
				onSearchRefs={(query) => {
					if (projectPath) return controller.target.branches.fetchRefs(projectPath, query);
				}}
				onCompare={() => void controller.compareCurrentSpecification()}
				onClose={() => controller.closeComparisonDialog()}
			/>
		{/if}
	</GitProjectContent>
</div>
