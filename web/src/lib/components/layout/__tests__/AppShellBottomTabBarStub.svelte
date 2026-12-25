<script lang="ts">
	import type { MobileWorkspaceTabId } from '$lib/components/workspace/mobile-workspace-tabs';
	import type { MobileNavigationExtra } from '$lib/layout/mobile-navigation';

	let {
		activeItem,
		extras,
		onTabChange,
		onMenuClick,
	}: {
		activeItem: MobileWorkspaceTabId;
		extras: readonly MobileNavigationExtra[];
		onTabChange: (tab: MobileWorkspaceTabId) => void;
		onMenuClick: () => void;
	} = $props();
</script>

<div data-testid="bottom-tab-bar-stub" data-active-item={activeItem} data-extras={extras.join(' ')}>
	<button type="button" onclick={onMenuClick}>Open chat drawer</button>
	<button type="button" onclick={() => onTabChange('chat')}>Select Chat tab</button>
	<button type="button" onclick={() => onTabChange('terminal')}>Select Terminal tab</button>
	<button type="button" onclick={() => onTabChange('git')}>Select Git tab</button>
	<button type="button" onclick={() => onTabChange('files')}>Select Files tab</button>
	{#if extras.includes('workflows')}
		<button type="button" onclick={() => onTabChange('workflows')}>Select Workflows tab</button>
	{/if}
</div>
