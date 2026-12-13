<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { revokeScriptGrant, setChatScriptPermissions } from '$lib/api/script-permissions';
	import type { ScriptPermissions } from '$shared/script-permissions';
	import type {
		ScriptPolicySession,
		ScriptPolicyTarget,
	} from '$lib/chat/conversation/script-policy-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import ScriptPermissionsDialog from './ScriptPermissionsDialog.svelte';
	import ScriptPolicyScope from './ScriptPolicyScope.svelte';

	let { target, chatTitle, onClose, onSave, getFocusReturnTarget }: {
		target: ScriptPolicyTarget;
		chatTitle: string;
		onClose: () => void;
		onSave: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
	} = $props();

	let current = $state.raw<ScriptPolicySession | null>(null);
	let revokeError = $state<string | null>(null);

	async function save(policy: ScriptPermissions, signal: AbortSignal, revision?: string): Promise<void> {
		if (!current) throw new Error(m.script_permissions_policy_unavailable());
		await current.mutate((snapshot, requestSignal) => {
			if (snapshot.policyRevision !== revision) throw new Error(m.script_permissions_target_changed());
			return setChatScriptPermissions({
				chatId: snapshot.chatId,
				transcriptViewId: snapshot.transcriptViewId,
				agentOwnershipEpoch: snapshot.agentOwnershipEpoch,
				policyRevision: snapshot.policyRevision,
				scriptPermissions: policy,
			}, requestSignal);
		}, signal);
		if (!signal.aborted) onSave();
	}

	async function revoke(grantId: string): Promise<void> {
		const session = current;
		if (!session || session.target.transcriptViewId === null || session.writing || !session.fresh) return;
		revokeError = null;
		try {
			await session.mutate((snapshot, signal) => {
				if (!snapshot.sessionGrants.some((grant) => grant.grantId === grantId)) {
					throw new Error(m.script_permissions_target_changed());
				}
				return revokeScriptGrant({ chatId: snapshot.chatId, grantId }, signal);
			});
		} catch (cause) {
			if (current === session) {
				revokeError = cause instanceof Error ? cause.message : m.script_permissions_policy_unavailable();
			}
		}
	}
</script>

<ScriptPolicyScope {target} active onSession={(session) => { current = session; }} />
<ScriptPermissionsDialog
	{chatTitle}
	saved={current?.snapshot?.scriptPermissions}
	effective={current?.snapshot?.effective}
	policyRevision={current?.snapshot?.policyRevision}
	unavailable={!current?.fresh || current.writing}
	loadError={current && !current.connected ? m.script_permissions_policy_unavailable() : current?.error}
	onRefresh={current?.connected ? () => void current?.refresh() : undefined}
	onSave={save}
	{onClose}
	{getFocusReturnTarget}
>
	{#snippet approvals(saving)}
		{@const grants = current?.target.transcriptViewId ? current.snapshot?.sessionGrants ?? [] : []}
		{#if grants.length}
			<section class="min-w-0 space-y-2 border-t border-border pt-3">
				<h3 class="text-sm font-semibold">{m.script_permissions_session_grants()}</h3>
				<ul class="divide-y divide-border">
					{#each grants as grant (grant.grantId)}
						<li class="flex flex-wrap items-start justify-between gap-2 py-2 text-sm">
							<div class="min-w-0 wrap-anywhere">
								<p class="font-medium">{grant.operation.summary}</p>
								{#each grant.operation.details as detail, index (index)}
									<p class="whitespace-pre-wrap text-xs">{detail}</p>
								{/each}
							</div>
							<Button
								type="button"
								variant="outline"
								disabled={saving || !current?.fresh || current.writing}
								onclick={() => void revoke(grant.grantId)}
							>{m.script_permissions_revoke()}</Button>
						</li>
					{/each}
				</ul>
			</section>
		{/if}
		{#if revokeError}<p role="alert" class="wrap-anywhere text-sm text-destructive">{revokeError}</p>{/if}
	{/snippet}
</ScriptPermissionsDialog>
