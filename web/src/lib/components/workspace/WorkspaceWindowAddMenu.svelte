<script lang="ts">
	import MessagesSquare from '@lucide/svelte/icons/messages-square';
	import GitHubIcon from '$lib/components/icons/GitHubIcon.svelte';
	import GitGraph from '@lucide/svelte/icons/git-graph';
	import type { Component } from 'svelte';
	import Plus from '@lucide/svelte/icons/plus';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuLabel,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
		DropdownMenuSub,
		DropdownMenuSubContent,
		DropdownMenuSubTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import Globe from '@lucide/svelte/icons/globe';
	import {
		getBrowserTabs,
		getNotifications,
		getTerminalRegistry,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import {
		PORTABLE_SINGLETON_KINDS,
		browserSurfaceId,
		singletonSurfaceId,
		terminalSurfaceId,
		type PortableSingletonKind,
		type WorkspaceWindowId,
		type WorkspaceWindowTabState,
	} from '$lib/workspace/surface-types.js';
	import WorkspaceSurfaceIcon from './WorkspaceSurfaceIcon.svelte';
	import WorkspaceWindowMenuRoot from './WorkspaceWindowMenuRoot.svelte';
	import type { WorkspaceWindowTabMeasure } from './workspace-window-add-layout.js';
	import { WorkspaceWindowAddMenuState } from './workspace-window-add-menu-state.svelte.js';
	import {
		DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		type WorkspaceWindowTitlebarMetrics,
	} from './workspace-window-chrome.js';
	import * as m from '$lib/paraglide/messages.js';
	import TerminalCreateAction from '$lib/components/terminal/TerminalCreateAction.svelte';
	import ExecutorHostCreateAction from '$lib/components/executors/ExecutorHostCreateAction.svelte';
	import { browserTabLabel } from '$lib/browser/tabs/browser-tab-display.js';
	import { browserTabKey, type BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';

	let {
		windowId,
		tabs,
		measure,
		titlebarMetrics = DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
	}: {
		windowId: WorkspaceWindowId;
		tabs: WorkspaceWindowTabState;
		measure: WorkspaceWindowTabMeasure | null;
		titlebarMetrics?: WorkspaceWindowTitlebarMetrics;
	} = $props();

	interface WorkspaceWindowAddCommand {
		readonly id: string;
		readonly kind: PortableSingletonKind;
		readonly label: string;
		readonly onclick: () => void;
	}
	type TerminalAddAction = { readonly id: 'new-terminal'; readonly kind: 'terminal' };
	type BrowserAddAction = { readonly id: 'new-browser-tab'; readonly kind: 'browser' };
	type ViewGroupId = 'git-views' | 'chat-views' | 'github-views';
	interface ViewGroup {
		readonly id: ViewGroupId;
		readonly kinds: readonly PortableSingletonKind[];
		readonly label: () => string;
		readonly icon: Component<{ size?: number }>;
	}
	interface ViewGroupAction {
		readonly id: ViewGroupId;
		readonly kind: 'view-group';
		readonly label: string;
		readonly icon: Component<{ size?: number }>;
		readonly actions: readonly WorkspaceWindowAddCommand[];
	}
	type WorkspaceWindowAddAction =
		WorkspaceWindowAddCommand | TerminalAddAction | BrowserAddAction | ViewGroupAction;
	const ADD_VIEWS: readonly (PortableSingletonKind | ViewGroup)[] = [
		{
			id: 'git-views',
			kinds: ['git', 'git-history', 'git-compare', 'commit'],
			label: m.workspace_git_views,
			icon: GitGraph,
		},
		'files',
		'tickets',
		'usage',
		{
			id: 'chat-views',
			kinds: ['chat-map', 'chat-canvas', 'chat-board'],
			label: m.workspace_chat_views,
			icon: MessagesSquare,
		},
		{
			id: 'github-views',
			kinds: ['pull-requests'],
			label: m.workspace_github_views,
			icon: GitHubIcon,
		},
	];

	const ADD_ACTION_CONTROL_CLASS =
		'flex shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-disabled:pointer-events-none aria-disabled:opacity-50 disabled:pointer-events-none disabled:opacity-50';

	const workspace = getWorkspaceCoordinator();
	const terminals = getTerminalRegistry();
	const browserTabs = getBrowserTabs();
	const notifications = getNotifications();
	let creatingTerminal = $state(false);
	let menuChoosesTerminalHost = $state(false);
	let creatingBrowserTab = $state(false);
	let menuChoosesBrowserHost = $state(false);
	const browserCreationExecutorId = $derived(workspace.browserCreationExecutorId);
	const browserCreateLabels = $derived({
		create: m.browser_new_tab(),
		creating: m.browser_creating_tab(),
		limitReached: m.browser_tab_limit_reached(),
		unavailable: m.browser_host_unavailable_short(),
	});
	const unplacedBrowserTabs = $derived(
		browserTabs.orderedTabs.filter(
			(entry) => !workspace.layout.surface(browserSurfaceId(entry.ref)),
		),
	);
	const hasUnplacedBrowserTabs = $derived(unplacedBrowserTabs.length > 0);
	const creationExecutorId = $derived(workspace.terminalCreationExecutorIdFor(windowId));
	const unplacedTerminalSessions = $derived(
		terminals.orderedSessions.filter(
			(session) => !workspace.layout.surface(terminalSurfaceId(session.metadata.terminalId)),
		),
	);
	const availableSingletonKinds = $derived(
		PORTABLE_SINGLETON_KINDS.filter((kind) => !tabs.order.includes(singletonSurfaceId(kind))),
	);
	const singletonLabels: Record<PortableSingletonKind, () => string> = {
		git: m.workspace_surface_git_workbench,
		'git-history': m.workspace_surface_git_history,
		'git-compare': m.workspace_surface_git_compare,
		'pull-requests': m.workspace_surface_pull_requests,
		files: m.workspace_surface_files,
		commit: m.workspace_surface_commit,
		'chat-map': m.workspace_surface_chat_map,
		'chat-canvas': m.workspace_surface_chat_canvas,
		'chat-board': m.workspace_surface_chat_board,
		tickets: m.tickets_title,
		usage: m.workspace_surface_usage,
	};
	const eligibleActions = $derived.by((): readonly WorkspaceWindowAddAction[] => {
		const actions: WorkspaceWindowAddAction[] = [];
		for (const view of ADD_VIEWS) {
			if (typeof view === 'string') {
				if (availableSingletonKinds.includes(view)) actions.push(singletonAction(view));
				continue;
			}
			const members = view.kinds
				.filter((kind) => availableSingletonKinds.includes(kind))
				.map(singletonAction);
			if (members.length === 0) continue;
			actions.push({
				id: view.id,
				kind: 'view-group',
				label: view.label(),
				icon: view.icon,
				actions: members,
			});
		}
		actions.push({ id: 'new-terminal', kind: 'terminal' });
		if (browserTabs.hosts.length > 0) actions.push({ id: 'new-browser-tab', kind: 'browser' });
		return actions;
	});
	const hasUnplacedTerminalSessions = $derived(unplacedTerminalSessions.length > 0);
	const menuState = new WorkspaceWindowAddMenuState({
		get windowId() {
			return windowId;
		},
		get measure() {
			return measure;
		},
		get actionIds() {
			return eligibleActions.map((action) => action.id);
		},
		get hasUnplacedResources() {
			return hasUnplacedTerminalSessions || hasUnplacedBrowserTabs;
		},
		get controlWidthPx() {
			return titlebarMetrics.controlSizePx;
		},
	});
	const inlineActions = $derived(eligibleActions.slice(0, menuState.inlineActionCount));
	const menuActions = $derived(eligibleActions.slice(menuState.inlineActionCount));
	const showOverflowMenu = $derived(menuActions.length > 0);

	function singletonAction(kind: PortableSingletonKind): WorkspaceWindowAddCommand {
		return {
			id: `singleton:${kind}`,
			kind,
			label: openSingletonLabel(kind),
			onclick: () => openSingleton(kind),
		};
	}

	function notifyFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	function addControlStyle(): string {
		return `height: ${titlebarMetrics.controlSizePx}px; width: ${titlebarMetrics.controlSizePx}px;`;
	}

	function openSingleton(kind: PortableSingletonKind): void {
		void workspace.openSingletonAsTab(kind, windowId).catch(notifyFailure);
	}

	function openSingletonLabel(kind: PortableSingletonKind): string {
		if (kind === 'chat-map') return m.workspace_open_chat_map();
		if (kind === 'chat-canvas') return m.workspace_open_chat_canvas();
		if (kind === 'chat-board') return m.workspace_open_chat_board();
		return m.workspace_open_surface({ surface: singletonLabels[kind]() });
	}

	async function createTerminal(executorId?: string): Promise<void> {
		if (creatingTerminal) return;
		creatingTerminal = true;
		try {
			await workspace.createTerminal(windowId, `workspace-window:${windowId}`, executorId);
		} catch (error) {
			notifications.error(error instanceof Error ? error.message : m.terminal_create_failed());
		} finally {
			creatingTerminal = false;
		}
	}

	function captureTerminalMenu(open: boolean): void {
		if (open) menuChoosesTerminalHost = terminals.hasRemoteHosts;
	}

	function captureBrowserMenu(open: boolean): void {
		if (open) menuChoosesBrowserHost = browserTabs.hasRemoteHosts;
	}

	function captureOverflowMenu(open: boolean): void {
		captureTerminalMenu(open);
		captureBrowserMenu(open);
	}

	async function createBrowserTab(executorId?: string): Promise<void> {
		if (creatingBrowserTab) return;
		creatingBrowserTab = true;
		try {
			await workspace.createBrowserTab(executorId ?? browserCreationExecutorId, windowId);
		} catch (error) {
			notifications.error(error instanceof Error ? error.message : m.browser_open_failed());
		} finally {
			creatingBrowserTab = false;
		}
	}

	function openBrowserTab(tab: BrowserTabRef): void {
		void workspace.openBrowserTab(tab, windowId).catch(notifyFailure);
	}
</script>

{#snippet addActionMenuItem(
	action: WorkspaceWindowAddCommand | TerminalAddAction | BrowserAddAction,
	group?: string,
)}
	{#if action.kind === 'browser'}
		<ExecutorHostCreateAction
			choices={browserTabs}
			labels={browserCreateLabels}
			actionId={action.id}
			hostIcon={Globe}
			mode="menu"
			menuChoosesHost={menuChoosesBrowserHost}
			busy={creatingBrowserTab}
			defaultExecutorId={browserCreationExecutorId}
			oncreate={(executorId) => void createBrowserTab(executorId)}
		/>
	{:else if action.kind === 'terminal'}
		<TerminalCreateAction
			{terminals}
			mode="menu"
			menuChoosesHost={menuChoosesTerminalHost}
			busy={creatingTerminal}
			defaultExecutorId={creationExecutorId}
			oncreate={(executorId) => void createTerminal(executorId)}
		/>
	{:else}
		<DropdownMenuItem
			data-workspace-window-add-action={action.id}
			data-workspace-window-add-group={group}
			onSelect={action.onclick}
		>
			<WorkspaceSurfaceIcon kind={action.kind} />
			{action.label}
		</DropdownMenuItem>
	{/if}
{/snippet}

{#snippet viewGroupMenuItems(group: ViewGroupAction)}
	{#each group.actions as action (action.id)}
		{@render addActionMenuItem(action, group.id)}
	{/each}
{/snippet}

{#snippet unplacedTerminalMenuItems()}
	<DropdownMenuLabel>{m.workspace_open_terminals()}</DropdownMenuLabel>
	{#each unplacedTerminalSessions as session (session.metadata.terminalId)}
		<DropdownMenuItem
			onSelect={() => void workspace.openTerminalSession(session.metadata.terminalId, windowId)}
		>
			<WorkspaceSurfaceIcon kind="terminal" />
			{terminals.displayName(session.metadata)}
		</DropdownMenuItem>
	{/each}
{/snippet}

{#snippet unplacedBrowserMenuItems()}
	<DropdownMenuLabel>{m.browser_open_tabs()}</DropdownMenuLabel>
	{#each unplacedBrowserTabs as entry (browserTabKey(entry.ref))}
		<svelte:boundary>
			<DropdownMenuItem onSelect={() => openBrowserTab(entry.ref)}>
				<WorkspaceSurfaceIcon kind="browser" />
				<span class="min-w-0 flex-1 truncate">{browserTabLabel(entry.tab)}</span>
				<span class="max-w-28 shrink-0 truncate text-xs text-muted-foreground"
					>{entry.tab.openedBy === 'agent'
						? m.browser_tab_menu_agent_detail({
								executor: browserTabs.executorLabel(entry.ref.executorId),
							})
						: browserTabs.executorLabel(entry.ref.executorId)}</span
				>
			</DropdownMenuItem>
			{#snippet failed()}
				<DropdownMenuItem disabled>{m.workspace_surface_browser()}</DropdownMenuItem>
			{/snippet}
		</svelte:boundary>
	{/each}
{/snippet}

<div
	bind:this={menuState.controlsElement}
	class="flex shrink-0 items-center gap-[2px]"
	data-workspace-window-add-controls={windowId}
>
	{#each inlineActions as action (action.id)}
		{#if action.kind === 'view-group'}
			<WorkspaceWindowMenuRoot root={DropdownMenu}>
				{#snippet trigger()}
					<DropdownMenuTrigger
						class={ADD_ACTION_CONTROL_CLASS}
						style={addControlStyle()}
						aria-label={action.label}
						title={action.label}
						data-workspace-window-add-action={action.id}
						data-workspace-window-add-inline={action.id}
						data-workspace-window-add-group-trigger={action.id}
					>
						<action.icon size={titlebarMetrics.iconSizePx} />
					</DropdownMenuTrigger>
				{/snippet}
				<DropdownMenuContent
					align="end"
					class="w-64"
					data-workspace-window-add-menu={windowId}
					data-workspace-window-group-menu={action.id}
					getFocusReturnTarget={() => menuState.focusReturnTarget(action.id)}
					onCloseAutoFocus={(event) => menuState.handleCloseAutoFocus(event)}
				>
					{@render viewGroupMenuItems(action)}
				</DropdownMenuContent>
			</WorkspaceWindowMenuRoot>
		{:else if action.kind === 'terminal' && hasUnplacedTerminalSessions}
			<WorkspaceWindowMenuRoot root={DropdownMenu} onOpenChange={captureTerminalMenu}>
				{#snippet trigger()}
					<DropdownMenuTrigger
						class={ADD_ACTION_CONTROL_CLASS}
						style={addControlStyle()}
						aria-label={m.workspace_terminal_actions()}
						title={m.workspace_terminal_actions()}
						data-workspace-window-add-action={action.id}
						data-workspace-window-add-terminal-trigger={windowId}
					>
						<WorkspaceSurfaceIcon kind="terminal" size={titlebarMetrics.iconSizePx} />
					</DropdownMenuTrigger>
				{/snippet}
				<DropdownMenuContent
					align="end"
					class="w-64"
					data-workspace-window-add-menu={windowId}
					data-workspace-window-add-terminal-menu={windowId}
					getFocusReturnTarget={() => menuState.focusReturnTarget(action.id)}
					onCloseAutoFocus={(event) => menuState.handleCloseAutoFocus(event)}
				>
					{@render addActionMenuItem(action)}
					<DropdownMenuSeparator />
					{@render unplacedTerminalMenuItems()}
				</DropdownMenuContent>
			</WorkspaceWindowMenuRoot>
		{:else if action.kind === 'browser' && hasUnplacedBrowserTabs}
			<WorkspaceWindowMenuRoot root={DropdownMenu} onOpenChange={captureBrowserMenu}>
				{#snippet trigger()}
					<DropdownMenuTrigger
						class={ADD_ACTION_CONTROL_CLASS}
						style={addControlStyle()}
						aria-label={m.browser_tab_actions()}
						title={m.browser_tab_actions()}
						data-workspace-window-add-action={action.id}
						data-workspace-window-add-browser-trigger={windowId}
					>
						<WorkspaceSurfaceIcon kind="browser" size={titlebarMetrics.iconSizePx} />
					</DropdownMenuTrigger>
				{/snippet}
				<DropdownMenuContent
					align="end"
					class="w-72"
					data-workspace-window-add-menu={windowId}
					data-workspace-window-add-browser-menu={windowId}
					getFocusReturnTarget={() => menuState.focusReturnTarget(action.id)}
					onCloseAutoFocus={(event) => menuState.handleCloseAutoFocus(event)}
				>
					{@render addActionMenuItem(action)}
					<DropdownMenuSeparator />
					{@render unplacedBrowserMenuItems()}
				</DropdownMenuContent>
			</WorkspaceWindowMenuRoot>
		{:else if action.kind === 'browser'}
			<ExecutorHostCreateAction
				choices={browserTabs}
				labels={browserCreateLabels}
				actionId={action.id}
				hostIcon={Globe}
				{windowId}
				busy={creatingBrowserTab}
				defaultExecutorId={browserCreationExecutorId}
				controlClass={ADD_ACTION_CONTROL_CLASS}
				controlStyle={addControlStyle()}
				oncreate={(executorId) => void createBrowserTab(executorId)}
			/>
		{:else if action.kind === 'terminal'}
			<TerminalCreateAction
				{terminals}
				{windowId}
				busy={creatingTerminal}
				defaultExecutorId={creationExecutorId}
				controlClass={ADD_ACTION_CONTROL_CLASS}
				controlStyle={addControlStyle()}
				oncreate={(executorId) => void createTerminal(executorId)}
			/>
		{:else}
			<button
				type="button"
				class={ADD_ACTION_CONTROL_CLASS}
				style={addControlStyle()}
				aria-label={action.label}
				title={action.label}
				data-workspace-window-add-action={action.id}
				data-workspace-window-add-inline={action.id}
				onclick={action.onclick}
			>
				<WorkspaceSurfaceIcon kind={action.kind} size={titlebarMetrics.iconSizePx} />
			</button>
		{/if}
	{/each}
	{#if showOverflowMenu}
		<WorkspaceWindowMenuRoot
			root={DropdownMenu}
			bind:open={menuState.overflowMenuOpen}
			onOpenChange={captureOverflowMenu}
		>
			{#snippet trigger()}
				<DropdownMenuTrigger
					class={ADD_ACTION_CONTROL_CLASS}
					style={addControlStyle()}
					aria-label={m.workspace_add_to_window()}
					title={m.workspace_add_to_window()}
					data-workspace-window-add-trigger={windowId}
				>
					<Plus size={titlebarMetrics.iconSizePx} />
				</DropdownMenuTrigger>
			{/snippet}
			<DropdownMenuContent
				bind:ref={menuState.overflowMenuContent}
				getFocusReturnTarget={() => menuState.focusReturnTarget()}
				align="end"
				class="w-64"
				data-workspace-window-add-menu={windowId}
				onOpenAutoFocus={(event) => menuState.handleOpenAutoFocus(event)}
				onCloseAutoFocus={(event) => menuState.handleCloseAutoFocus(event)}
			>
				{#each menuActions as action (action.id)}
					{#if action.kind === 'view-group'}
						<DropdownMenuSub>
							<DropdownMenuSubTrigger data-workspace-window-add-action={action.id}>
								<action.icon />
								{action.label}
							</DropdownMenuSubTrigger>
							<DropdownMenuSubContent
								class="w-64"
								data-workspace-window-add-menu={windowId}
								data-workspace-window-group-menu={action.id}
							>
								{@render viewGroupMenuItems(action)}
							</DropdownMenuSubContent>
						</DropdownMenuSub>
					{:else}
						{@render addActionMenuItem(action)}
					{/if}
				{/each}
				{#if hasUnplacedTerminalSessions}
					<DropdownMenuSeparator />
					{@render unplacedTerminalMenuItems()}
				{/if}
				{#if hasUnplacedBrowserTabs}
					<DropdownMenuSeparator />
					{@render unplacedBrowserMenuItems()}
				{/if}
			</DropdownMenuContent>
		</WorkspaceWindowMenuRoot>
	{/if}
</div>
