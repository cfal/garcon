<script module lang="ts">
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';

	const terminalRenderer = lazyRenderer(
		() => import('$lib/components/terminal/TerminalSurface.svelte'),
	);
	const terminalLauncherRenderer = lazyRenderer(
		() => import('$lib/components/terminal/TerminalLauncherSurface.svelte'),
	);
	const fileRenderer = lazyRenderer(() => import('$lib/components/files/FileSurface.svelte'));
	const browserRenderer = lazyRenderer(
		() => import('$lib/components/browser/BrowserSurface.svelte'),
	);
	const filesRenderer = lazyRenderer(() => import('$lib/components/files/FilesPanel.svelte'));
	const gitWorkbenchRenderer = lazyRenderer(
		() => import('$lib/components/git/GitWorkbenchPanel.svelte'),
	);
	const gitHistoryRenderer = lazyRenderer(
		() => import('$lib/components/git/GitHistoryPanel.svelte'),
	);
	const gitCompareRenderer = lazyRenderer(
		() => import('$lib/components/git/GitComparePanel.svelte'),
	);
	const pullRequestsRenderer = lazyRenderer(
		() => import('$lib/components/pr/PullRequestsPanel.svelte'),
	);
	const commitRenderer = lazyRenderer(() => import('$lib/components/git/CommitSurface.svelte'));
	const chatMapRenderer = lazyRenderer(
		() => import('$lib/components/chat-map/ChatMapPanel.svelte'),
	);
	const chatCanvasRenderer = lazyRenderer(
		() => import('$lib/components/chat-canvas/ChatCanvasSurface.svelte'),
	);
	const chatBoardRenderer = lazyRenderer(
		() => import('$lib/components/chat-board/ChatBoardPanel.svelte'),
	);
	const ticketsRenderer = lazyRenderer(() => import('$lib/components/tickets/TicketsPanel.svelte'));
	const usageRenderer = lazyRenderer(() => import('$lib/components/usage/UsagePanel.svelte'));
	const workflowEditorRenderer = lazyRenderer(
		() => import('$lib/components/workflows/WorkflowEditorSurface.svelte'),
	);
	const workflowRunRenderer = lazyRenderer(
		() => import('$lib/components/workflows/WorkflowRunSurface.svelte'),
	);
</script>

<script lang="ts">
	import {
		getChatSessions,
		getTicketSourceNavigation,
		getAuth,
		getRemoteSettings,
		getFileSessions,
		getSingletonSurfaces,
		getWorkspaceContext,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import type { WorkspaceWindowId, SurfaceDescriptor } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import {
		setSurfaceFrameBridge,
		type SurfaceFrameBridge,
	} from '$lib/workspace/surface-frame-context.js';
	import X from '@lucide/svelte/icons/x';
	import type { ComponentProps } from 'svelte';
	import SurfaceErrorState from './SurfaceErrorState.svelte';
	import LazyContent from '$lib/components/shared/LazyContent.svelte';
	import ProjectSurfaceGate from './ProjectSurfaceGate.svelte';
	import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';

	let {
		surface,
		presentation,
		visible,
		onAppendToChatDraft,
		onChooseProjectFolder,
		frameBridge,
	}: {
		surface: SurfaceDescriptor;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
		onAppendToChatDraft: ChatDraftAppend;
		onChooseProjectFolder?: () => void;
		frameBridge: SurfaceFrameBridge;
	} = $props();
	setSurfaceFrameBridge(() => frameBridge);
	const workspace = getWorkspaceCoordinator();
	const workspaceContext = getWorkspaceContext();
	const singletonSurfaces = getSingletonSurfaces();
	const files = getFileSessions();
	const sessions = getChatSessions();
	const auth = getAuth();
	const remoteSettings = getRemoteSettings();
	const ticketSourceNavigation = getTicketSourceNavigation();
	const filesProjectState = $derived(workspaceContext.filesProjectState);

	function closeSurface(): void {
		void workspace.closeSurface(surface.id);
	}

	const failureActions = $derived({
		onClose: closeSurface,
		closeDisabled: workspace.isSurfaceCloseBlocked(surface.id),
	});
</script>

{#snippet loadingMessage(message: string)}
	{#if visible}
		<div class="grid h-full place-items-center text-sm text-muted-foreground">{message}</div>
	{/if}
{/snippet}

{#snippet rendererError(actions: ComponentProps<typeof SurfaceErrorState>)}
	<SurfaceErrorState
		{...actions}
		{frameBridge}
		onRetry={() => {
			actions.onRetry();
			void workspace.retryPresentation(surface.id, presentation);
		}}
	/>
{/snippet}

<svelte:boundary>
	{#if surface.type === 'terminal'}
		<LazyContent load={terminalRenderer} error={rendererError} {...failureActions}>
			{#snippet loading()}{@render loadingMessage(m.workspace_loading_terminal())}{/snippet}
			{#snippet children(TerminalSurface)}
				<TerminalSurface terminalId={surface.terminalId} host={presentation} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'terminal-launcher'}
		<LazyContent load={terminalLauncherRenderer} {...failureActions}>
			{#snippet children(TerminalLauncherSurface)}
				<TerminalLauncherSurface
					host={presentation === 'mobile' ? workspace.defaultWindowId : presentation}
				/>
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'file'}
		{@const session = files.get(surface.fileSessionId)}
		{#if session}
			<LazyContent load={fileRenderer} error={rendererError} {...failureActions}>
				{#snippet children(FileSurface)}
					<FileSurface
						{session}
						{presentation}
						{onAppendToChatDraft}
						onClose={closeSurface}
						closeDisabled={failureActions.closeDisabled}
					/>
				{/snippet}
			</LazyContent>
		{:else if visible}
			<div class="grid h-full place-items-center text-sm text-muted-foreground">
				<div class="text-center">
					<p>{m.workspace_file_session_unavailable()}</p>
					<button
						type="button"
						class="mt-3 inline-flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-xs text-foreground hover:bg-accent"
						onclick={closeSurface}
					>
						<X class="h-3.5 w-3.5" />
						{m.workspace_close_view()}
					</button>
				</div>
			</div>
		{/if}
	{:else if surface.type === 'workflow-editor'}
		<LazyContent load={workflowEditorRenderer} {...failureActions}>
			{#snippet loading()}{@render loadingMessage(m.workflow_loading())}{/snippet}
			{#snippet children(WorkflowEditorSurface)}
				<WorkflowEditorSurface
					surfaceId={surface.id}
					draftId={surface.draftId}
					{presentation}
					{visible}
				/>
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'workflow-run'}
		<LazyContent load={workflowRunRenderer} {...failureActions}>
			{#snippet loading()}{@render loadingMessage(m.workflow_loading())}{/snippet}
			{#snippet children(WorkflowRunSurface)}
				<WorkflowRunSurface surfaceId={surface.id} runId={surface.runId} {presentation} {visible} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'browser'}
		<LazyContent load={browserRenderer} {...failureActions}>
			{#snippet loading()}{@render loadingMessage(m.browser_loading_view())}{/snippet}
			{#snippet children(BrowserSurface)}
				<BrowserSurface tab={surface} {presentation} {visible} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'files'}
		{@const controller = singletonSurfaces.files()}
		<LazyContent load={filesRenderer} {...failureActions}>
			{#snippet loading()}
				<ProjectSurfaceGate
					projectState={filesProjectState}
					target={workspaceContext.currentTarget}
					retainedProjectPath={controller.tree.projectPath}
					retainedEffectiveProjectKey={controller.tree.effectiveProjectKey}
					serviceNotice={controller.serviceNotice}
					onChooseFolder={onChooseProjectFolder}
				>
					<div class="grid h-full place-items-center text-sm text-muted-foreground" role="status">
						{m.filetree_loading()}
					</div>
				</ProjectSurfaceGate>
			{/snippet}
			{#snippet children(FilesPanel)}
				<FilesPanel
					{presentation}
					projectState={filesProjectState}
					target={workspaceContext.currentTarget}
					{onChooseProjectFolder}
				/>
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'git'}
		{@const controller = singletonSurfaces.gitWorkbench()}
		<LazyContent load={gitWorkbenchRenderer} {...failureActions}>
			{#snippet children(GitWorkbenchPanel)}
				<GitWorkbenchPanel {controller} {presentation} {visible} {onAppendToChatDraft} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'git-history'}
		{@const controller = singletonSurfaces.gitHistory()}
		<LazyContent load={gitHistoryRenderer} {...failureActions}>
			{#snippet children(GitHistoryPanel)}
				<GitHistoryPanel {controller} {presentation} {visible} {onAppendToChatDraft} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'git-compare'}
		{@const controller = singletonSurfaces.gitCompare()}
		<LazyContent load={gitCompareRenderer} {...failureActions}>
			{#snippet children(GitComparePanel)}
				<GitComparePanel {controller} {presentation} {visible} {onAppendToChatDraft} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'pull-requests'}
		{@const controller = singletonSurfaces.pullRequests()}
		<LazyContent load={pullRequestsRenderer} {...failureActions}>
			{#snippet children(PullRequestsPanel)}
				<PullRequestsPanel {controller} isMobile={presentation === 'mobile'} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'commit'}
		{@const controller = singletonSurfaces.commit()}
		<LazyContent load={commitRenderer} {...failureActions}>
			{#snippet children(CommitSurface)}
				<CommitSurface {controller} {presentation} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'chat-map'}
		{@const controller = singletonSurfaces.chatMap()}
		<LazyContent load={chatMapRenderer} {...failureActions}>
			{#snippet children(ChatMapPanel)}
				<ChatMapPanel
					{controller}
					chats={sessions.orderedChats}
					selectedChatId={sessions.selectedChatId}
					{visible}
					{presentation}
				/>
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'chat-canvas'}
		{@const controller = singletonSurfaces.chatCanvas()}
		<LazyContent load={chatCanvasRenderer} {...failureActions}>
			{#snippet children(ChatCanvasSurface)}
				<ChatCanvasSurface {controller} {sessions} {visible} {presentation} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'tickets'}
		{@const controller = singletonSurfaces.tickets()}
		<LazyContent load={ticketsRenderer} {...failureActions}>
			{#snippet children(TicketsPanel)}
				<TicketsPanel
					{controller}
					{visible}
					onClose={presentation === 'mobile' ? closeSurface : undefined}
					closeDisabled={failureActions.closeDisabled}
					chats={sessions.orderedChats}
					onOpenSource={(source) =>
						void ticketSourceNavigation.open(source, presentation, () => controller.bootstrap)}
					username={auth.user?.username ?? 'local'}
					ownerKey={auth.user?.id ?? 'local'}
					pinnedProjectPaths={remoteSettings.snapshot?.paths.pinnedProjectPaths ?? []}
					directory={workspaceContext.current?.projectPath ?? null}
					executorId={workspaceContext.current?.executorId}
					onOpenChat={(chatId) => {
						if (presentation === 'mobile') void workspace.showChatInCurrentWindow(chatId);
						else void workspace.showChatInWindow(chatId, presentation);
					}}
				/>
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'usage'}
		{@const controller = singletonSurfaces.usage()}
		<LazyContent load={usageRenderer} {...failureActions}>
			{#snippet children(UsagePanel)}
				<UsagePanel {controller} {presentation} />
			{/snippet}
		</LazyContent>
	{:else if surface.type === 'singleton' && surface.kind === 'workflows'}
		<button type="button" onclick={() => void workspace.openSingleton('workflows')}
			>{m.workflow_open_library()}</button
		>
	{:else if surface.type === 'singleton' && surface.kind === 'chat-board'}
		{@const controller = singletonSurfaces.chatBoard()}
		<LazyContent load={chatBoardRenderer} {...failureActions}>
			{#snippet children(ChatBoardPanel)}
				<ChatBoardPanel
					{controller}
					{sessions}
					{presentation}
					{visible}
					onOpenChat={(chatId) => {
						if (presentation === 'mobile') void workspace.showChatInCurrentWindow(chatId);
						else void workspace.showChatInWindow(chatId, presentation);
					}}
				/>
			{/snippet}
		</LazyContent>
	{/if}

	{#snippet failed(cause, reset)}
		<SurfaceErrorState
			message={cause instanceof Error ? cause.message : m.workspace_surface_render_failed()}
			onRetry={reset}
			onReload={() => window.location.reload()}
			{...failureActions}
		/>
	{/snippet}
</svelte:boundary>
