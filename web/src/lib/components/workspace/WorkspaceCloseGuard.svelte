<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { getWorkspaceCoordinator } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';

	const workspace = getWorkspaceCoordinator();
	let cancel = $state<HTMLButtonElement | null>(null);
</script>

{#if workspace.closeGuardRequest}
	{@const request = workspace.closeGuardRequest}
	{#key request}
		<Dialog.Root
			open
			onOpenChange={(open) => {
				if (!open && workspace.closeGuardRequest === request) workspace.resolveCloseGuard(false);
			}}
		>
			<Dialog.Content
				class="sm:max-w-md"
				showCloseButton={false}
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					cancel?.focus();
				}}
			>
				<Dialog.Header class="min-w-0">
					<Dialog.Title class="min-w-0">
						{#if request.positionLabel}
							<span class="block max-h-24 overflow-y-auto leading-snug [overflow-wrap:anywhere]"
								>{request.title}</span
							>
							<span class="mt-2 block text-sm">{request.positionLabel}</span>
						{:else}
							{request.title}
						{/if}
					</Dialog.Title>
					<Dialog.Description>{request.description}</Dialog.Description>
				</Dialog.Header>
				<Dialog.Footer>
					<Button
						bind:ref={cancel}
						variant="ghost"
						onclick={() => workspace.resolveCloseGuard(false)}
					>
						{m.common_cancel()}
					</Button>
					<Button
						variant="destructive"
						onclick={(event) => {
							if (
								!event.currentTarget.isConnected ||
								event.detail > 1 ||
								workspace.closeGuardRequest !== request
							)
								return;
							workspace.resolveCloseGuard(true);
						}}
					>
						{request.confirmLabel}
					</Button>
				</Dialog.Footer>
			</Dialog.Content>
		</Dialog.Root>
	{/key}
{/if}
