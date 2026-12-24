<script lang="ts">
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
	import { getWorkspaceCoordinator } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';

	const workspace = getWorkspaceCoordinator();
</script>

{#if workspace.closeGuardRequest}
	{@const request = workspace.closeGuardRequest}
	{#key request}
		<ConfirmDialog
			open
			compact
			showCloseButton={false}
			initialFocus="cancel"
			description={request.description}
			cancelLabel={m.common_cancel()}
			cancelVariant="ghost"
			confirmLabel={request.confirmLabel}
			onCancel={() => {
				if (workspace.closeGuardRequest === request) workspace.resolveCloseGuard(false);
			}}
			onConfirm={(event) => {
				if (
					!event.currentTarget.isConnected ||
					event.detail > 1 ||
					workspace.closeGuardRequest !== request
				) return;
				workspace.resolveCloseGuard(true);
			}}
		>
			{#snippet title()}
				{#if request.positionLabel}
					<span class="block max-h-24 overflow-y-auto leading-snug [overflow-wrap:anywhere]"
						>{request.title}</span
					>
					<span class="mt-2 block text-sm">{request.positionLabel}</span>
				{:else}
					{request.title}
				{/if}
			{/snippet}
		</ConfirmDialog>
	{/key}
{/if}
