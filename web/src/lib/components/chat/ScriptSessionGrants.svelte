<script lang="ts">
	import { tick } from 'svelte';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import { revokeScriptGrant } from '$lib/api/script-permissions';
	import type { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import { Button } from '$lib/components/ui/button';
	import * as Popover from '$lib/components/ui/popover';
	import * as m from '$lib/paraglide/messages.js';

	let {
		session,
		scrollContainer,
	}: { session: ScriptPolicySession; scrollContainer: HTMLElement | null } = $props();
	const grants = $derived(session.snapshot?.sessionGrants ?? []);
	let open = $state(false);
	let error = $state<string>();
	let content = $state<HTMLElement | null>(null);
	let closeButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);
	const id = $props.id();

	$effect.pre(() => {
		if (!open || grants.length > 0) return;
		if (session.snapshot && content?.contains(document.activeElement)) {
			const region = scrollContainer;
			void tick().then(() => {
				if (
					session.snapshot &&
					region?.isConnected &&
					region === scrollContainer &&
					document.activeElement === document.body
				)
					region.focus({ preventScroll: true });
			});
		}
		open = false;
		error = undefined;
	});

	async function revoke(grantId: string) {
		if (content?.contains(document.activeElement)) closeButton?.focus({ preventScroll: true });
		error = undefined;
		try {
			await session.revoke(grantId, revokeScriptGrant);
		} catch (reason) {
			error = reason instanceof Error ? reason.message : m.script_grants_error();
		}
	}
</script>

{#if grants.length}
	<div class="flex shrink-0 justify-start ps-2 pe-16">
		<Popover.Root bind:open>
			<Popover.Trigger
				class="inline-flex min-h-[44px] min-w-0 items-center gap-1.5 rounded-md px-2 text-xs text-muted-foreground hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring pointer-fine:min-h-8"
			>
				<ShieldCheck class="size-4 shrink-0" aria-hidden="true" />
				<span class="truncate">{m.script_grants_trigger({ count: grants.length })}</span>
			</Popover.Trigger>
			<Popover.Content
				bind:ref={content}
				side="top"
				align="start"
				aria-labelledby={id}
				class="max-h-[min(calc(var(--app-height,100dvh)*0.65),var(--bits-popover-content-available-height))] w-[min(24rem,calc(var(--app-width,100vw)-2rem))] overflow-y-auto overscroll-contain p-3 text-sm"
			>
				<div class="flex items-center justify-between gap-2">
					<h3 {id} class="font-medium">{m.script_grants_title()}</h3>
					<Button
						size="sm"
						bind:ref={closeButton}
						variant="ghost"
						class="min-h-[44px] pointer-fine:min-h-8"
						onclick={() => (open = false)}>{m.common_close()}</Button
					>
				</div>
				{#if error || session.error}<p role="alert" class="wrap-anywhere text-xs text-destructive">
						{error ?? session.error}
					</p>{/if}
				<ul class="divide-y">
					{#each grants as grant (grant.grantId)}
						<li class="flex flex-wrap items-center justify-between gap-2 py-2">
							<div class="min-w-0 flex-1 basis-36 wrap-anywhere">
								<p>{grant.operation.summary}</p>
								{#each grant.operation.details as detail, index (index)}
									<p class="text-xs text-muted-foreground">{detail}</p>
								{/each}
							</div>
							<Button
								variant="outline"
								size="sm"
								class="min-h-[44px] pointer-fine:min-h-8"
								aria-label={m.script_grants_revoke_named({ operation: grant.operation.summary })}
								disabled={!session.canRevoke}
								onclick={() => void revoke(grant.grantId)}>{m.script_grants_revoke()}</Button
							>
						</li>
					{/each}
				</ul>
			</Popover.Content>
		</Popover.Root>
	</div>
{/if}
