<script lang="ts">
	import {
		SurfaceFrameBridge,
		setSurfaceFrameBridge,
	} from '$lib/workspace/surface-frame-context.js';
	import * as Dialog from '$lib/components/ui/dialog';
	import { getWorkflowWorkspace } from '$lib/context';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import Maximize from '@lucide/svelte/icons/maximize-2';
	import Minimize from '@lucide/svelte/icons/minimize-2';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import WorkflowLibrary from './WorkflowLibrary.svelte';
	import WorkflowEditorHeading from './WorkflowEditorHeading.svelte';
	import WorkflowEditorSurface from './WorkflowEditorSurface.svelte';

	let {
		presentation,
		onviewruns,
	}: { presentation: WorkspaceWindowId | 'mobile'; onviewruns: (id: string) => void } = $props();
	const bridge = new SurfaceFrameBridge();
	setSurfaceFrameBridge(() => bridge);
	const workflows = getWorkflowWorkspace();
	let maximized = $state(false);
	const draftId = $derived(workflows.editorDraftId);
	const headingDraftId = $derived(workflows.ownerReady ? draftId : null);
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open) workflows.closeLibrary();
	}}
>
	<Dialog.Content
		class={`flex flex-col gap-0 overflow-hidden p-0 max-sm:h-[var(--app-height,100dvh)] max-sm:max-h-[var(--app-height,100dvh)] max-sm:w-[var(--app-width,100%)] max-sm:max-w-full max-sm:rounded-none ${maximized ? 'top-[var(--app-sheet-center-y,50%)] h-[var(--app-sheet-height,100dvh)] max-h-[var(--app-sheet-height,100dvh)] w-[var(--app-width,100%)] max-w-full rounded-none sm:max-w-full' : 'h-[calc(var(--app-height,100dvh)*0.86)] sm:w-[var(--app-width,100%)] sm:max-w-[min(calc(var(--app-width,100vw)*0.94),76rem)]'}`}
	>
		<Dialog.Header
			class="min-h-12 min-w-0 shrink-0 flex-row items-center gap-1 border-b py-1.5 ps-2 pe-12 sm:gap-3 sm:py-3 sm:ps-4 max-sm:[&_[data-workflow-name]]:flex-[1_1_7rem]"
		>
			<Dialog.Title
				class={headingDraftId ? 'sr-only' : 'min-w-0 flex-1 truncate text-start text-base'}
				>{m.workflow_sidebar_title()}</Dialog.Title
			>
			{#if headingDraftId}
				<button
					type="button"
					class="workflow-button shrink-0 max-sm:size-9 max-sm:justify-center"
					aria-label={m.workflow_open_library()}
					onclick={() => workflows.showLibrary()}><ArrowLeft class="size-4" /></button
				>
				<WorkflowEditorHeading draftId={headingDraftId} />
			{/if}
			<button
				type="button"
				class="hidden shrink-0 sm:block"
				aria-label={maximized ? m.file_session_restore_dialog() : m.file_session_maximize_dialog()}
				onclick={() => (maximized = !maximized)}
			>
				{#if maximized}<Minimize class="size-4" />{:else}<Maximize class="size-4" />{/if}
			</button>
		</Dialog.Header>
		<div class="min-h-0 flex-1">
			{#if draftId}
				{#key draftId}<WorkflowEditorSurface
						surfaceId={`workflow-editor:${draftId}`}
						{draftId}
						heading="external"
						{presentation}
						visible
					/>{/key}
			{:else}
				<WorkflowLibrary visible {presentation} {onviewruns} />
			{/if}
		</div>
	</Dialog.Content>
</Dialog.Root>
