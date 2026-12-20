<script lang="ts">
	import { onDestroy } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { buildPermissionOptions } from '$lib/chat/composer/composer-controls.js';
	import type { PermissionReviews } from '$lib/chat/conversation/permission-review.svelte.js';
	import type { PermissionDestination } from '$shared/permission-review';
	import * as m from '$lib/paraglide/messages.js';

	let {
		reviews,
		agentLabel,
		executorLabel,
	}: {
		reviews: PermissionReviews;
		agentLabel?: (target: PermissionDestination) => string;
		executorLabel?: (executorId: string) => string;
	} = $props();
	onDestroy(() => reviews.invalidate());
</script>

{#snippet destination(value: PermissionDestination)}
	<p class="break-words text-sm [overflow-wrap:anywhere]">
		<strong
			>{agentLabel?.(value) ?? value.agentId} · {buildPermissionOptions([value.permissionMode])[0]
				.label}</strong
		>
		<br />{executorLabel?.(value.executorId) ?? value.executorId} · {value.projectPath}
		<br />{[value.model, value.apiProviderId, value.modelEndpointId, value.modelProtocol]
			.filter(Boolean)
			.join(' · ')}
	</p>
{/snippet}

{#if reviews.prompt}
	{@const { review, alternatives } = reviews.prompt}
	{@const { source, target } = review.confirmation}
	{@const agent = agentLabel?.(target) ?? target.agentId}
	{@const bypass =
		target.permissionMode === 'manualBypass' || target.permissionMode === 'bypassPermissions'}
	<Dialog.Root
		open
		onOpenChange={(open) => {
			if (!open) reviews.choose(null);
		}}
	>
		<Dialog.Content class="max-h-[90dvh] overflow-y-auto sm:max-w-lg">
			<Dialog.Header>
				<Dialog.Title>{m.chat_review_title()}</Dialog.Title>
				<Dialog.Description>
					{#if bypass && review.supportedModes.length === 1}
						{m.chat_review_only({
							agent,
							mode: buildPermissionOptions([target.permissionMode])[0].label,
						})}
					{:else}
						{bypass ? m.chat_review_bypass({ agent }) : m.chat_review_change()}
					{/if}
				</Dialog.Description>
			</Dialog.Header>
			<div>{m.chat_review_from()}{@render destination(source)}</div>
			<div>{m.chat_review_to()}{@render destination(target)}</div>
			<div class="flex flex-col gap-2">
				<Button variant="outline" onclick={() => reviews.choose(null)}>{m.common_cancel()}</Button>
				{#each buildPermissionOptions(alternatives) as option (option.value)}
					<Button variant="secondary" onclick={() => reviews.choose(option.value)}>
						{m.chat_review_use({ mode: option.label })}
					</Button>
				{/each}
				<Button
					class="h-auto whitespace-normal"
					onclick={() => reviews.choose(target.permissionMode)}
				>
					{m.chat_review_accept({
						agent,
						mode: buildPermissionOptions([target.permissionMode])[0].label,
					})}
				</Button>
			</div>
		</Dialog.Content>
	</Dialog.Root>
{/if}
