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
	const workflowLibraryRenderer = lazyRenderer(
		() => import('$lib/components/workflows/WorkflowLibrary.svelte'),
	);
	const workflowEditorRenderer = lazyRenderer(
		() => import('$lib/components/workflows/WorkflowEditorSurface.svelte'),
	);
	const workflowRunRenderer = lazyRenderer(
		() => import('$lib/components/workflows/WorkflowRunSurface.svelte'),
	);
</script>

<script lang="ts">
	import { page } from '$app/state';
	import { workflowOriginFromUrl } from '$lib/workflows/runs/workflow-origin-link.js';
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
	import ProjectSurfaceGate from './ProjectSurfaceGate.svelte';
	import SurfaceErrorState from './SurfaceErrorState.svelte';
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
</script>

<svelte:boundary>
	{#if surface.type === 'terminal'}
		{#await terminalRenderer()}
			{#if visible}<div class="grid h-full place-items-center text-sm text-muted-foreground">
					{m.workspace_loading_terminal()}
				</div>{/if}
		{:then TerminalSurface}
			<TerminalSurface terminalId={surface.terminalId} host={presentation} />
		{/await}
	{:else if surface.type === 'terminal-launcher'}
		{#await terminalLauncherRenderer() then TerminalLauncherSurface}
			<TerminalLauncherSurface
				host={presentation === 'mobile' ? workspace.defaultWindowId : presentation}
			/>
		{/await}
	{:else if surface.type === 'file'}
		{@const session = files.get(surface.fileSessionId)}
		{#if session}
			{#await fileRenderer() then FileSurface}
				<FileSurface
					{session}
					{presentation}
					{onAppendToChatDraft}
					onClose={() => void workspace.closeSurface(surface.id)}
					closeDisabled={workspace.isSurfaceCloseBlocked(surface.id)}
				/>
			{/await}
		{:else if visible}
			<div class="grid h-full place-items-center text-sm text-muted-foreground">
				<div class="text-center">
					<p>{m.workspace_file_session_unavailable()}</p>
					<button
						type="button"
						class="mt-3 inline-flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-xs text-foreground hover:bg-accent"
						onclick={() => void workspace.closeSurface(surface.id)}
					>
						<X class="h-3.5 w-3.5" />
						{m.workspace_close_view()}
					</button>
				</div>
			</div>
		{/if}
	{:else if surface.type === 'workflow-editor'}
		{#await workflowEditorRenderer()}
			{#if visible}<div class="grid h-full place-items-center text-sm text-muted-foreground">
					{m.workflow_loading()}
				</div>{/if}
		{:then WorkflowEditorSurface}
			<WorkflowEditorSurface
				surfaceId={surface.id}
				draftId={surface.draftId}
				{presentation}
				{visible}
			/>
		{/await}
	{:else if surface.type === 'workflow-run'}
		{#await workflowRunRenderer()}
			{#if visible}<div class="grid h-full place-items-center text-sm text-muted-foreground">
					{m.workflow_loading()}
				</div>{/if}
		{:then WorkflowRunSurface}
			<WorkflowRunSurface surfaceId={surface.id} runId={surface.runId} {presentation} {visible} />
		{/await}
	{:else if surface.type === 'browser'}
		{#await browserRenderer()}
			{#if visible}<div class="grid h-full place-items-center text-sm text-muted-foreground">
					{m.browser_loading_view()}
				</div>{/if}
		{:then BrowserSurface}
			<BrowserSurface tab={surface} {presentation} {visible} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'files'}
		{#await filesRenderer()}
			{@const controller = singletonSurfaces.files()}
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
		{:then FilesPanel}
			<FilesPanel
				{presentation}
				projectState={filesProjectState}
				target={workspaceContext.currentTarget}
				{onChooseProjectFolder}
			/>
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'git'}
		{@const controller = singletonSurfaces.gitWorkbench()}
		{#await gitWorkbenchRenderer() then GitWorkbenchPanel}
			<GitWorkbenchPanel {controller} {presentation} {visible} {onAppendToChatDraft} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'git-history'}
		{@const controller = singletonSurfaces.gitHistory()}
		{#await gitHistoryRenderer() then GitHistoryPanel}
			<GitHistoryPanel {controller} {presentation} {visible} {onAppendToChatDraft} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'git-compare'}
		{@const controller = singletonSurfaces.gitCompare()}
		{#await gitCompareRenderer() then GitComparePanel}
			<GitComparePanel {controller} {presentation} {visible} {onAppendToChatDraft} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'pull-requests'}
		{@const controller = singletonSurfaces.pullRequests()}
		{#await pullRequestsRenderer() then PullRequestsPanel}
			{@const origin = visible ? workflowOriginFromUrl(page.url.searchParams) : null}
			<PullRequestsPanel
				{controller}
				isMobile={presentation === 'mobile'}
				focusPull={origin?.kind === 'pullRequest' ? origin : null}
			/>
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'commit'}
		{@const controller = singletonSurfaces.commit()}
		{#await commitRenderer() then CommitSurface}
			<CommitSurface {controller} {presentation} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'chat-map'}
		{@const controller = singletonSurfaces.chatMap()}
		{#await chatMapRenderer() then ChatMapPanel}
			<ChatMapPanel
				{controller}
				chats={sessions.orderedChats}
				selectedChatId={sessions.selectedChatId}
				{visible}
				{presentation}
			/>
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'chat-canvas'}
		{@const controller = singletonSurfaces.chatCanvas()}
		{#await chatCanvasRenderer() then ChatCanvasSurface}
			<ChatCanvasSurface {controller} {sessions} {visible} {presentation} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'tickets'}
		{@const controller = singletonSurfaces.tickets()}
		{#await ticketsRenderer() then TicketsPanel}
			<TicketsPanel
				{controller}
				{visible}
				onClose={presentation === 'mobile'
					? () => void workspace.closeSurface(surface.id)
					: undefined}
				closeDisabled={workspace.isSurfaceCloseBlocked(surface.id)}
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
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'usage'}
		{@const controller = singletonSurfaces.usage()}
		{#await usageRenderer() then UsagePanel}
			<UsagePanel {controller} {presentation} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'workflows'}
		{#await workflowLibraryRenderer() then WorkflowLibrary}
			<WorkflowLibrary {visible} {presentation} />
		{/await}
	{:else if surface.type === 'singleton' && surface.kind === 'chat-board'}
		{@const controller = singletonSurfaces.chatBoard()}
		{#await chatBoardRenderer() then ChatBoardPanel}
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
		{/await}
	{/if}

	{#snippet failed(error, reset)}
		<SurfaceErrorState
			message={error instanceof Error ? error.message : m.workspace_surface_render_failed()}
			onRetry={reset}
			onClose={() => void workspace.closeSurface(surface.id)}
			closeDisabled={workspace.isSurfaceCloseBlocked(surface.id)}
		/>
	{/snippet}
</svelte:boundary>
