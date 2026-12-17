<script lang="ts">
	import type { ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
	import { onDestroy } from 'svelte';
	import ChatEmptyState from '$lib/components/chat/ChatEmptyState.svelte';
	import ChatLoadingState from '$lib/components/chat/ChatLoadingState.svelte';
	import ConversationPanel from '$lib/components/chat/ConversationPanel.svelte';
	import { resolveChatSurfacePresentation } from '$lib/components/chat/chat-surface-presentation.js';
	import type { ConversationPanelActions } from '$lib/components/chat/conversation-panel-actions.js';
	import {
		getChatSessions,
		getConversationPanels,
		getNotifications,
		getLocalSettings,
		getWorkspaceCoordinator,
		getWorkspaceWindowDnd,
	} from '$lib/context';
	import type { WorkspaceWindowNode } from '$lib/workspace/surface-types.js';
	import { resolveWorkspaceWindowCenterDropResult } from '$lib/workspace/window-dnd.svelte.js';
	import { resolveWorkspaceChatSwap } from '$lib/workspace/workspace-chat-placement.js';
	import {
		WINDOW_DROP_RESULT_INSETS,
		type WorkspaceWindowDropZone,
	} from '$lib/workspace/window-drop-geometry.js';
	import type { RenderedPortablePresentation } from '$lib/workspace/visible-presentations.js';
	import type { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
	import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
	import PortableSurfaceFrame from './PortableSurfaceFrame.svelte';
	import WorkspaceWindowTitleBar from './WorkspaceWindowTitleBar.svelte';
	import type { WorkspaceWindowTitlebarMetrics } from './workspace-window-chrome.js';
	import type { WorkspaceWindowSurfaceMenuItems } from './workspace-window-menu-contract.js';
	import { cn } from '$lib/utils/cn';
	import * as m from '$lib/paraglide/messages.js';

	let {
		workspaceWindow,
		isCurrent,
		isVisible,
		retainFullscreenChats = false,
		hasLeftSeparator = false,
		hasRightSeparator = false,
		presentations,
		style,
		labelFor,
		panelActions,
		composerInsetPx,
		composerNotice,
		titlebarMetrics,
		surfaceMenuItems,
		frameBridge,
		surfaceStyle,
		onAppendToChatDraft,
		onChooseProjectFolder,
	}: {
		workspaceWindow: WorkspaceWindowNode;
		isCurrent: boolean;
		isVisible: boolean;
		retainFullscreenChats?: boolean;
		hasLeftSeparator?: boolean;
		hasRightSeparator?: boolean;
		presentations: readonly RenderedPortablePresentation[];
		style: string;
		labelFor: (surfaceId: string) => string;
		panelActions: ConversationPanelActions | null;
		composerInsetPx: number;
		composerNotice: ComposerAvailabilityNoticePresentation | null;
		titlebarMetrics: WorkspaceWindowTitlebarMetrics;
		surfaceMenuItems?: WorkspaceWindowSurfaceMenuItems;
		frameBridge(surfaceId: string): SurfaceFrameBridge;
		surfaceStyle: string;
		onAppendToChatDraft: ChatDraftAppend;
		onChooseProjectFolder?: () => void;
	} = $props();

	const workspace = getWorkspaceCoordinator();
	const sessions = getChatSessions();
	const conversationPanels = getConversationPanels();
	const notifications = getNotifications();
	const dnd = getWorkspaceWindowDnd();
	const localSettings = getLocalSettings();
	const snapshot = $derived(workspace.layout.snapshot);
	const activeSurface = $derived(snapshot.surfaces[workspaceWindow.tabs.activeId] ?? null);
	const activeSurfaceIsCommandOwner = $derived(
		isVisible &&
			workspace.focusOwner.kind !== 'chat-list' &&
			workspace.focusOwner.surfaceId === activeSurface?.id,
	);
	const activeChat = $derived(
		activeSurface?.type === 'chat' && activeSurface.chatId
			? (sessions.byId[activeSurface.chatId] ?? null)
			: null,
	);
	const activePanel = $derived(
		activeSurface?.type === 'chat' ? conversationPanels.panel(activeSurface.id) : null,
	);
	const retainedInThisWindow = $derived(
		retainFullscreenChats &&
			activePanel !== null &&
			conversationPanels.retainedWindowId(activePanel.surfaceId) === workspaceWindow.id,
	);
	const composerPanel = $derived(conversationPanels.composerPanel);
	const activeChatIsComposerAnchor = $derived(
		activeSurface?.type === 'chat' &&
			activeSurface.chatId !== null &&
			conversationPanels.isComposerTarget(activeSurface.id, activeSurface.chatId),
	);
	const activeChatOwnsComposer = $derived(
		isVisible && activePanel !== null && activePanel === composerPanel,
	);
	const activeChatPresentation = $derived(
		resolveChatSurfacePresentation(activeChat, sessions.isLoadingChats),
	);
	const chatSurface = $derived.by(() => {
		for (const surfaceId of workspaceWindow.tabs.order) {
			const surface = snapshot.surfaces[surfaceId];
			if (surface?.type === 'chat') return surface;
		}
		return null;
	});
	const chatIsActive = $derived(activeSurface?.id === chatSurface?.id);
	const windowPresentations = $derived(
		presentations.filter((item) => item.windowId === workspaceWindow.id),
	);
	const activeDropTarget = $derived.by(() => {
		const target = dnd.activeTarget;
		return target?.kind === 'window' && target.windowId === workspaceWindow.id ? target : null;
	});
	const chatSwap = $derived(
		dnd.payload?.kind === 'chat' && activeDropTarget?.zone === 'center'
			? resolveChatSwap(dnd.payload.chatId)
			: null,
	);
	const existingChat = $derived(
		activeDropTarget && dnd.payload?.kind === 'chat' && dnd.hasChatPlacement(dnd.payload.chatId),
	);
	const resultZone = $derived(existingChat ? 'center' : activeDropTarget?.zone);
	const blockedReason = $derived(existingChat ? undefined : activeDropTarget?.blockedReason);
	const dropLayerInsetClass = $derived.by(() => {
		if (dnd.payload?.kind === 'chat') return 'inset-0';
		return 'inset-x-0 bottom-0';
	});
	const dropLayerTopPx = $derived(
		dnd.payload?.kind === 'chat' ? undefined : titlebarMetrics.heightPx,
	);

	function resolveChatSwap(chatId: string) {
		if (!localSettings.swapDraggedOpenChats) return null;
		return resolveWorkspaceChatSwap(snapshot, chatId, workspaceWindow.id);
	}

	function dropZoneLabel(zone: WorkspaceWindowDropZone): string {
		switch (zone) {
			case 'top':
				return m.workspace_open_new_window_above();
			case 'bottom':
				return m.workspace_open_new_window_below();
			case 'left':
				return m.workspace_open_new_window_left();
			case 'right':
				return m.workspace_open_new_window_right();
			case 'center':
				return m.workspace_drop_zone_add_tab();
		}
	}

	function resultLabel(): string {
		if (!activeDropTarget) return '';
		switch (blockedReason) {
			case 'same-window':
				return m.workspace_drop_zone_same_window();
			case 'too-small':
				return m.workspace_drop_zone_too_small();
			case 'resource-ceiling':
				return m.workspace_drop_zone_window_limit();
			case 'fullscreen':
				return m.workspace_drop_zone_exit_fullscreen();
		}
		if (chatSwap) return m.workspace_drop_zone_swap_chats();
		if (existingChat) {
			return m.workspace_show_existing_chat();
		}
		if (
			activeDropTarget.zone === 'center' &&
			resolveWorkspaceWindowCenterDropResult(snapshot, dnd.payload, workspaceWindow.id) ===
				'replace-chat'
		) {
			return m.workspace_drop_zone_replace_chat();
		}
		return dropZoneLabel(activeDropTarget.zone);
	}

	function dropResultClass(): string {
		if (blockedReason) return 'border-destructive/50 bg-destructive/15';
		if (resultZone === 'center') return 'border-accent/50 bg-accent/20';
		return 'border-primary/50 bg-primary/20';
	}

	function notifyFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	async function handleDrop(event: DragEvent): Promise<void> {
		const commit = dnd.handleWindowDrop(workspaceWindow.id, event);
		if (!commit || commit.target.kind !== 'window') return;
		try {
			if (commit.payload.kind === 'chat') {
				if (commit.target.zone === 'center') {
					const swap = resolveChatSwap(commit.payload.chatId);
					if (swap) {
						await workspace.swapChatIntoWindow(
							commit.payload.chatId,
							workspaceWindow.id,
							swap.displacedChatId,
						);
					} else {
						await workspace.showChatInWindow(commit.payload.chatId, workspaceWindow.id);
					}
				} else {
					await workspace.openChatInNewWindow(
						commit.payload.chatId,
						workspaceWindow.id,
						commit.target.zone,
					);
				}
			} else if (commit.target.zone === 'center') {
				await workspace.moveTabToWindow(commit.payload.surfaceId, workspaceWindow.id);
			} else {
				await workspace.moveTabToNewWindow(
					commit.payload.surfaceId,
					workspaceWindow.id,
					commit.target.zone,
				);
			}
		} catch (error) {
			notifyFailure(error);
		}
	}

	let pendingPointerId: number | null = null;

	function isIsolatedTabCloseEvent(event: Event): boolean {
		return (
			event.target instanceof Element &&
			Boolean(event.target.closest('[data-workspace-window-tab-close]'))
		);
	}

	function clearPointerReleaseListeners(): void {
		document.removeEventListener('pointerup', releaseWindowPointerInteraction, true);
		document.removeEventListener('pointercancel', cancelWindowPointerInteraction, true);
		pendingPointerId = null;
	}

	function beginWindowPointerInteraction(event: PointerEvent): void {
		if (isIsolatedTabCloseEvent(event)) return;
		clearPointerReleaseListeners();
		pendingPointerId = event.pointerId;
		workspace.beginWindowPointerInteraction(workspaceWindow.id, event.pointerId);
		document.addEventListener('pointerup', releaseWindowPointerInteraction, true);
		document.addEventListener('pointercancel', cancelWindowPointerInteraction, true);
	}

	function releaseWindowPointerInteraction(event: PointerEvent): void {
		if (event.pointerId !== pendingPointerId) return;
		clearPointerReleaseListeners();
		workspace.releaseWindowPointerInteraction(workspaceWindow.id, event.pointerId);
	}

	function cancelWindowPointerInteraction(event: PointerEvent): void {
		if (event.pointerId !== pendingPointerId) return;
		clearPointerReleaseListeners();
		workspace.cancelWindowPointerInteraction(workspaceWindow.id, event.pointerId);
	}

	onDestroy(clearPointerReleaseListeners);
</script>

<section
	data-workspace-window-id={workspaceWindow.id}
	data-workspace-window-current={isCurrent ? 'true' : undefined}
	data-workspace-window-active-surface={workspaceWindow.tabs.activeId}
	class={cn(
		'absolute flex min-h-0 min-w-0 flex-col overflow-hidden',
		!isVisible && 'hidden',
	)}
	{style}
	inert={!isVisible}
	aria-hidden={!isVisible}
	aria-label={m.workspace_window_region({ title: labelFor(workspaceWindow.tabs.activeId) })}
	onpointerdowncapture={beginWindowPointerInteraction}
	onclickcapture={(event) => {
		if (!isIsolatedTabCloseEvent(event)) {
			workspace.commitWindowPointerInteraction(workspaceWindow.id);
		}
	}}
	oncontextmenucapture={() => workspace.commitWindowPointerInteraction(workspaceWindow.id)}
	ondragover={(event) => dnd.handleWindowDragOver(workspaceWindow.id, event)}
	ondragleave={(event) => dnd.handleWindowDragLeave(workspaceWindow.id, event)}
	ondrop={(event) => void handleDrop(event)}
>
	<div
		class={cn(
			'relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background',
			isCurrent ? 'z-10' : 'z-0',
		)}
	>
		<WorkspaceWindowTitleBar
			{workspaceWindow}
			{labelFor}
			{dnd}
			{isCurrent}
			{surfaceMenuItems}
			{titlebarMetrics}
		/>
		<div
			class={cn(
				'relative min-h-0 flex-1 overflow-hidden',
				hasLeftSeparator && 'any-pointer-coarse:ml-3',
				hasRightSeparator && 'any-pointer-coarse:mr-3',
			)}
			data-workspace-window-content={workspaceWindow.id}
		>
			{#if chatSurface}
				<div
					data-workspace-surface-id={chatSurface.id}
					id={`${workspaceWindow.id}-panel-${chatSurface.id}`}
					role="tabpanel"
					tabindex="-1"
					aria-labelledby={`${workspaceWindow.id}-tab-${chatSurface.id}`}
					inert={!chatIsActive}
					aria-hidden={!chatIsActive}
					class="absolute inset-0"
					class:invisible={!chatIsActive}
					class:pointer-events-none={!chatIsActive}
					onfocusin={() => workspace.noteSurfaceFocus(chatSurface.id)}
				>
					{#if chatIsActive && activeChat && activePanel && (isVisible || retainedInThisWindow)}
						{#key activePanel}
							{const panel = activePanel}
							{const surfaceId = chatSurface.id}
							{const initialChat = activeChat}
							{const panelChat = $derived(activeChat?.id === panel.chatId ? activeChat : initialChat)}
							<ConversationPanel
								{surfaceId}
								chat={panelChat}
								{panel}
								isCommandOwner={activeSurfaceIsCommandOwner}
								ownsComposer={activeChatOwnsComposer}
								isVisible={isVisible && chatIsActive}
								actions={panelActions}
								composerInsetPx={activeChatOwnsComposer ? composerInsetPx : 0}
								composerNotice={activeChatOwnsComposer ? composerNotice : null}
							/>
						{/key}
					{:else if isVisible && chatIsActive && (activeChatPresentation === 'loading' || (activeChat && !activePanel))}
						<ChatLoadingState announcementsEnabled={activeChatIsComposerAnchor} />
					{:else if isVisible && chatIsActive}
						<div class="grid h-full place-items-center text-sm text-muted-foreground">
							<ChatEmptyState />
						</div>
					{/if}
				</div>
			{/if}
			{#each windowPresentations as item (`${item.presentation}:${item.surfaceId}`)}
				{@const surface = snapshot.surfaces[item.surfaceId]}
				{#if surface}
					{#key `${item.presentation}:${surface.id}`}
						<PortableSurfaceFrame
							{surface}
							presentation={item.presentation}
							visible={item.visible}
							style={surfaceStyle}
							{onAppendToChatDraft}
							{onChooseProjectFolder}
							frameBridge={frameBridge(surface.id)}
						/>
					{/key}
				{/if}
			{/each}
		</div>
	</div>
	{#if dnd.isDragging && (!dnd.hasChatDropTarget(workspaceWindow.id) || activeDropTarget)}
		<div
			class={cn('pointer-events-auto absolute z-45', dropLayerInsetClass)}
			style:top={dropLayerTopPx === undefined ? undefined : `${dropLayerTopPx}px`}
			data-workspace-window-drop-layer={workspaceWindow.id}
		>
			{#if resultZone}
				<div
					data-workspace-window-drop-result={resultZone}
					role="status"
					aria-label={m.workspace_window_drop_target()}
					class={cn(
						'pointer-events-none absolute flex items-center justify-center rounded-lg border-2 transition-all duration-150',
						WINDOW_DROP_RESULT_INSETS[resultZone],
						dropResultClass(),
					)}
				>
					<span class="rounded-md bg-background/90 px-2 py-0.5 text-[10px] font-medium shadow-sm">
						{resultLabel()}
					</span>
				</div>
			{/if}
		</div>
	{/if}
</section>
