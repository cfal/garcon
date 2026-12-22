<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import ComposerStatusBar from '../ComposerStatusBar.svelte';
	import { TRAY_ACTION_BUTTON_CLASS } from '$lib/chat/composer/composer-status-bar.js';

	let {
		agentCounts,
		owningRunId = null,
		onOwningRun,
		onAgents,
		isMobile = false,
		items = { projectPath: false, gitBranch: false, commit: false, discoverGit: false },
	}: {
		agentCounts?: { total: number; running: number };
		owningRunId?: string | null;
		onOwningRun?: () => void;
		onAgents?: () => void;
		isMobile?: boolean;
		items?: ComponentProps<typeof ComposerStatusBar>['items'];
	} = $props();
</script>

<ComposerStatusBar
	chatMaxWidth="medium"
	projectPath="/project"
	summary={null}
	isRefreshing={false}
	onCommit={() => {}}
	{items}
	{agentCounts}
	{owningRunId}
	{onOwningRun}
	{onAgents}
	{isMobile}
>
	{#snippet agents(_compact, folded)}
		{#if agentCounts?.total}
			<button
				type="button"
				hidden={folded}
				aria-label="Agents"
				class="{TRAY_ACTION_BUTTON_CLASS} w-[32px]"
				data-composer-control="agents"
				onclick={onAgents}>Agents</button
			>
		{/if}
	{/snippet}
</ComposerStatusBar>
