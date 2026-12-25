<script lang="ts">
	import { fromAction } from 'svelte/attachments';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import X from '@lucide/svelte/icons/x';
	import {
		getFileSessions,
		getSurfaceFrames,
		getTerminalRegistry,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import { shouldWaitForFileRenderer } from '$lib/components/files/file-renderer-frame.js';
	import { shouldWaitForTerminalRenderer } from '$lib/components/terminal/terminal-renderer-frame.js';
	import * as m from '$lib/paraglide/messages.js';
	import { surfaceFrame } from '$lib/workspace/surface-frame-action.js';
	import type { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
	import type { WorkspaceWindowId, SurfaceDescriptor } from '$lib/workspace/surface-types.js';
	import PortableSurfaceContent from './PortableSurfaceContent.svelte';
	import SurfaceErrorState from './SurfaceErrorState.svelte';
	import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';

	let {
		surface,
		presentation,
		visible,
		style,
		onAppendToChatDraft,
		onChooseProjectFolder,
		frameBridge,
	}: {
		surface: SurfaceDescriptor;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
		style: string;
		onAppendToChatDraft: ChatDraftAppend;
		onChooseProjectFolder?: () => void;
		frameBridge: SurfaceFrameBridge;
	} = $props();

	const workspace = getWorkspaceCoordinator();
	const fileSessions = getFileSessions();
	const terminals = getTerminalRegistry();
	const surfaceFrames = getSurfaceFrames();
	const fileSession = $derived(
		surface.type === 'file' ? fileSessions.get(surface.fileSessionId) : null,
	);
	const terminalSession = $derived(
		surface.type === 'terminal' ? (terminals.sessions[surface.terminalId] ?? null) : null,
	);
	const showMobileNavigation = $derived(
		presentation === 'mobile' &&
			(surface.type === 'workflow-editor' ||
				surface.type === 'workflow-run' ||
				(surface.type === 'singleton' &&
			(surface.kind === 'commit' ||
				surface.kind === 'chat-board' ||
				surface.kind === 'chat-map' ||
				surface.kind === 'chat-canvas' ||
				surface.kind === 'pull-requests' ||
				surface.kind === 'usage'))),
	);
	const attachFrame = fromAction(surfaceFrame, () => ({
		registry: surfaceFrames,
		surfaceId: surface.id,
		host: presentation,
		version: workspace.frameVersion(surface.id),
		renderer: frameBridge,
		waitForRenderer:
			(surface.type === 'terminal' && shouldWaitForTerminalRenderer(terminalSession)) ||
			(surface.type === 'file' && shouldWaitForFileRenderer(fileSession)),
	}));
</script>

<div
	data-workspace-surface-id={surface.id}
	onfocusin={() => workspace.noteSurfaceFocus(surface.id)}
	onpointerdown={() => workspace.noteSurfaceFocus(surface.id)}
	id={`${presentation}-panel-${surface.id}`}
	role="tabpanel"
	tabindex="-1"
	aria-labelledby={presentation !== 'mobile' ? `${presentation}-tab-${surface.id}` : undefined}
	inert={!visible}
	aria-hidden={!visible}
	class="absolute z-20 min-h-0 min-w-0 overflow-hidden bg-background"
	class:invisible={!visible}
	class:pointer-events-none={!visible}
	{style}
	{@attach attachFrame}
>
	{#if workspace.attachmentErrors[surface.id]}
		<SurfaceErrorState
			message={workspace.attachmentErrors[surface.id] || m.workspace_surface_attach_failed()}
			onRetry={() => void workspace.retryPresentation(surface.id, presentation)}
			onReload={() => window.location.reload()}
			onClose={() => void workspace.closeSurface(surface.id)}
			closeDisabled={workspace.isSurfaceCloseBlocked(surface.id)}
		/>
	{:else if showMobileNavigation}
		<div class="flex h-full min-h-0 flex-col">
			<div class="flex h-10 shrink-0 items-center gap-1 border-b border-border bg-background px-2">
				<button
					type="button"
					class="flex h-8 w-8 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
					onclick={() => void workspace.mobileBack()}
					aria-label={m.workspace_back()}
					title={m.workspace_back()}
				>
					<ArrowLeft class="h-4 w-4" />
				</button>
				<button
					type="button"
					class="flex h-8 w-8 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
					onclick={() => void workspace.closeSurface(surface.id)}
					disabled={workspace.isSurfaceCloseBlocked(surface.id)}
					aria-label={m.workspace_close_view()}
					title={m.workspace_close_view()}
				>
					<X class="h-4 w-4" />
				</button>
			</div>
			<div class="min-h-0 flex-1 overflow-hidden">
				<PortableSurfaceContent
					{surface}
					{presentation}
					{visible}
					{onAppendToChatDraft}
					{onChooseProjectFolder}
					{frameBridge}
				/>
			</div>
		</div>
	{:else}
		<PortableSurfaceContent
			{surface}
			{presentation}
			{visible}
			{onAppendToChatDraft}
			{onChooseProjectFolder}
			{frameBridge}
		/>
	{/if}
</div>
