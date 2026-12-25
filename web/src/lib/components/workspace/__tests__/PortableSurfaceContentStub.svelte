<script lang="ts">
	import type { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
	import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
	import type { SurfaceDescriptor, WorkspaceWindowId } from '$lib/workspace/surface-types.js';

	let {
		surface,
		presentation,
	}: {
		surface: SurfaceDescriptor;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
		onAppendToChatDraft: ChatDraftAppend;
		onChooseProjectFolder?: () => void;
		frameBridge: SurfaceFrameBridge;
	} = $props();
</script>

<div
	data-testid="portable-surface-content"
	data-surface-id={surface.id}
	data-presentation={presentation}
>
	{surface.id} on {presentation}
</div>
