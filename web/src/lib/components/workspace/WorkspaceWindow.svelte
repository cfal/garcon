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
	import {
		isSidebarDragPayload,
		resolveSidebarConversationDrop,
		sidebarDropTarget,
		type SidebarConversationDrop,
	} from '$lib/workspace/workspace-sidebar-drop.js';
	import type { ConversationContent } from '$lib/workspace/workspace-conversation-slot.js';
	import { WINDOW_DROP_RESULT_INSETS } from '$lib/workspace/window-drop-geometry.js';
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
			? sessions.chatForPresentation(activeSurface.chatId)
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
	const isSidebarDrag = $derived(isSidebarDragPayload(dnd.payload));
	const splitLabels = {
		top: m.workspace_open_new_window_above,
		bottom: m.workspace_open_new_window_below,
		left: m.workspace_open_new_window_left,
		right: m.workspace_open_new_window_right,
	};
	const blockedLabels = {
		'same-window': m.workspace_drop_zone_same_window,
		'too-small': m.workspace_drop_zone_too_small,
		'resource-ceiling': m.workspace_drop_zone_window_limit,
		fullscreen: m.workspace_drop_zone_exit_fullscreen,
	};
	const centerDropLabels = {
		'add-tab': m.workspace_drop_zone_add_tab,
		'replace-chat': m.workspace_drop_zone_replace_chat,
		'replace-run': m.workspace_drop_zone_replace_run,
	};
	const swapLabels = {
		chat: {
			chat: m.workspace_drop_zone_swap_chats,
			run: m.workspace_drop_zone_swap_chat_and_run,
		},
		run: {
			chat: m.workspace_drop_zone_swap_chat_and_run,
			run: m.workspace_drop_zone_swap_runs,
		},
	};

	function sidebarDropLabel(drop: SidebarConversationDrop, target: ConversationContent): string {
		if (drop.kind === 'swap') return swapLabels[target.kind][drop.displaced.kind]();
		if (drop.kind === 'focus') {
			return target.kind === 'chat'
				? m.workspace_show_existing_chat()
				: m.workspace_show_existing_run();
		}
		if (drop.kind === 'replace') {
			return centerDropLabels[drop.conversation === 'run' ? 'replace-run' : 'replace-chat']();
		}
		return centerDropLabels['add-tab']();
	}

	const dropPreview = $derived.by(() => {
		const target = dnd.activeTarget;
		if (target?.kind !== 'window' || target.windowId !== workspaceWindow.id) return null;

		const { zone, blockedReason } = target;
		const payload = dnd.payload;
		const sidebarTarget = isSidebarDragPayload(payload) ? sidebarDropTarget(payload) : null;
		const sidebarDrop =
			sidebarTarget &&
			resolveSidebarConversationDrop(
				snapshot,
				sidebarTarget,
				workspaceWindow.id,
				zone,
				localSettings.swapDraggedOpenChats,
			);
		if (zone !== 'center' && (sidebarDrop?.kind === 'split' || !sidebarTarget)) {
			return blockedReason
				? {
						zone,
						className: 'border-destructive/50 bg-destructive/15',
						label: blockedLabels[blockedReason](),
					}
				: { zone, className: 'border-primary/50 bg-primary/20', label: splitLabels[zone]() };
		}

		const label =
			sidebarTarget && sidebarDrop
				? sidebarDropLabel(sidebarDrop, sidebarTarget)
				: centerDropLabels[
						resolveWorkspaceWindowCenterDropResult(snapshot, payload, workspaceWindow.id)
					]();
		return { zone: 'center' as const, className: 'border-accent/50 bg-accent/20', label };
	});

	function notifyFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	async function handleDrop(event: DragEvent): Promise<void> {
		const commit = dnd.handleWindowDrop(workspaceWindow.id, event);
		if (!commit || commit.target.kind !== 'window') return;
		try {
			if (isSidebarDragPayload(commit.payload)) {
				await workspace.sidebarDrop.drop({
					snapshot,
					target: sidebarDropTarget(commit.payload),
					windowId: workspaceWindow.id,
					zone: commit.target.zone,
					swapEnabled: localSettings.swapDraggedOpenChats,
				});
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
	class={cn('absolute flex min-h-0 min-w-0 flex-col overflow-hidden', !isVisible && 'hidden')}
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
							{const panelChat = $derived(
								activeChat?.id === panel.chatId ? activeChat : initialChat,
							)}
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
	{#if dnd.isDragging && (!dnd.hasChatDropTarget(workspaceWindow.id) || dropPreview)}
		<div
			class={cn(
				'pointer-events-auto absolute z-45',
				isSidebarDrag ? 'inset-0' : 'inset-x-0 bottom-0',
			)}
			style:top={isSidebarDrag ? undefined : `${titlebarMetrics.heightPx}px`}
			data-workspace-window-drop-layer={workspaceWindow.id}
		>
			{#if dropPreview}
				<div
					data-workspace-window-drop-result={dropPreview.zone}
					role="status"
					aria-label={m.workspace_window_drop_target()}
					class={cn(
						'pointer-events-none absolute flex items-center justify-center rounded-lg border-2 transition-all duration-150',
						WINDOW_DROP_RESULT_INSETS[dropPreview.zone],
						dropPreview.className,
					)}
				>
					<span class="rounded-md bg-background/90 px-2 py-0.5 text-[10px] font-medium shadow-sm">
						{dropPreview.label}
					</span>
				</div>
			{/if}
		</div>
	{/if}
</section>
