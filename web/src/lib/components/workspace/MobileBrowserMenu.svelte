<script lang="ts">
	import Globe from '@lucide/svelte/icons/globe';
	import { getBrowserTabs, getNotifications, getWorkspaceCoordinator } from '$lib/context';
	import { shouldChooseServiceHost } from '$lib/executors/executor-service-hosts.js';
	import ExecutorHostCreateAction from '$lib/components/executors/ExecutorHostCreateAction.svelte';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';
	import BrowserTabMenuItems from './BrowserTabMenuItems.svelte';

	const tabs = getBrowserTabs();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	let busy = $state(false);
	let chooseHost = $state(false);
	let defaultHost = $state('');

	function captureHost(open: boolean): void {
		if (!open) return;
		defaultHost = workspace.browserCreationExecutorId;
		chooseHost = shouldChooseServiceHost(tabs, defaultHost);
	}

	function failed(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.browser_open_failed());
	}

	async function create(executorId = defaultHost): Promise<void> {
		if (busy) return;
		busy = true;
		try {
			await workspace.createBrowserTab(executorId);
		} catch (error) {
			failed(error);
		} finally {
			busy = false;
		}
	}
</script>

{#if tabs.hosts.length || tabs.orderedTabs.length}
	<DropdownMenu onOpenChange={captureHost}>
		<DropdownMenuTrigger
			aria-label={m.browser_tab_actions()}
			class="flex min-w-0 flex-col items-center gap-0.5 rounded-md px-1 py-1.5 text-muted-foreground hover:text-foreground"
		>
			<Globe class="size-5" />
			<span class="max-w-full truncate text-[10px] font-medium">{m.workspace_surface_browser()}</span>
		</DropdownMenuTrigger>
		<DropdownMenuContent align="end" side="top" class="w-72 max-w-[95vw]">
			<ExecutorHostCreateAction
				choices={tabs}
				labels={{
					create: m.browser_new_tab(),
					creating: m.browser_creating_tab(),
					limitReached: m.browser_tab_limit_reached(),
					unavailable: m.browser_host_unavailable_short(),
				}}
				actionId="new-browser-tab"
				hostIcon={Globe}
				mode="menu"
				menuChoosesHost={chooseHost}
				{busy}
				defaultExecutorId={defaultHost}
				oncreate={(executorId) => void create(executorId)}
			/>
			{#if tabs.orderedTabs.length}
				<DropdownMenuSeparator />
				<BrowserTabMenuItems
					entries={tabs.orderedTabs}
					onopen={(ref) => void workspace.openBrowserTab(ref).catch(failed)}
				/>
			{/if}
		</DropdownMenuContent>
	</DropdownMenu>
{/if}
