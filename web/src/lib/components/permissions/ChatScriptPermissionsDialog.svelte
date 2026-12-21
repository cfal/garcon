<script lang="ts">
	import { untrack } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import { getAppShell, getChatSessions } from '$lib/context';
	import { getWorkspaceScriptPolicy, revokeScriptGrant, setChatScriptPermissions } from '$lib/api/script-permissions';
	import { effectiveExecutorId, isExecutorId } from '$shared/executors';
	import type { ScriptPermissions, WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
	import type {
		ScriptPolicySession,
		ScriptPolicyTarget,
	} from '$lib/chat/conversation/script-policy-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import ScriptPermissionsDialog from './ScriptPermissionsDialog.svelte';
	import ScriptPolicyScope from './ScriptPolicyScope.svelte';

	let { target, chatTitle, executorId: providedExecutorId, onClose, onSave, getFocusReturnTarget }: {
		target: ScriptPolicyTarget;
		chatTitle: string;
		executorId?: string;
		onClose: () => void;
		onSave: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
	} = $props();

	const appShell = getAppShell();
	const sessions = getChatSessions();
	let current = $state.raw<ScriptPolicySession | null>(null);
	let revokeError = $state<string | null>(null);
	let catalog = $state.raw<WorkspaceScriptPolicySnapshot>();
	let catalogError = $state<string | null>(null);
	let catalogLoading = $state(false);
	let catalogRequest: AbortController | null = null;
	let catalogLoadedKey: string | undefined;

	const chatRevision = $derived(current?.snapshot?.policyRevision);
	const catalogLoadKey = $derived(
		chatRevision
			? `${chatRevision}:${target.chatId}:${target.transcriptViewId ?? ''}:${target.agentOwnershipEpoch}`
			: '',
	);
	const policyIdentity = $derived(
		current
			? `${current.target.chatId}:${current.target.transcriptViewId ?? ''}:${current.target.agentOwnershipEpoch}`
			: '',
	);
	const executorId = $derived.by(() => {
		if (providedExecutorId) return isExecutorId(providedExecutorId) ? providedExecutorId : undefined;
		const chat = sessions.byId[target.chatId];
		if (!chat) return undefined;
		const id = effectiveExecutorId(chat.executorId);
		return isExecutorId(id) ? id : undefined;
	});

	$effect(() => {
		const key = catalogLoadKey;
		if (!key || catalogLoadedKey === key) return;
		catalogLoadedKey = key;
		untrack(() => loadCatalog());
	});

	$effect(() => () => {
		catalogRequest?.abort();
		catalogRequest = null;
	});

	function loadCatalog(): void {
		const captured = {
			chatId: target.chatId,
			transcriptViewId: target.transcriptViewId,
			agentOwnershipEpoch: target.agentOwnershipEpoch,
		};
		catalogRequest?.abort();
		const request = new AbortController();
		catalogRequest = request;
		catalogLoading = true;
		catalogError = null;
		void getWorkspaceScriptPolicy(request.signal).then((snapshot) => {
			if (catalogRequest !== request || request.signal.aborted) return;
			if (target.chatId !== captured.chatId || target.transcriptViewId !== captured.transcriptViewId ||
				target.agentOwnershipEpoch !== captured.agentOwnershipEpoch) return;
			catalog = snapshot;
		}).catch((cause: unknown) => {
			if (catalogRequest !== request || request.signal.aborted) return;
			if (target.chatId !== captured.chatId || target.transcriptViewId !== captured.transcriptViewId ||
				target.agentOwnershipEpoch !== captured.agentOwnershipEpoch) return;
			catalog = undefined;
			catalogError = cause instanceof Error ? cause.message : m.permission_profile_chat_catalog_unavailable();
		}).finally(() => {
			if (catalogRequest === request) {
				catalogRequest = null;
				catalogLoading = false;
			}
		});
	}

	function refresh(): void {
		void current?.refresh();
		loadCatalog();
	}

	function reviewExecutor(): void {
		const id = executorId;
		if (!id || !current?.fresh || current.writing) return;
		onClose();
		appShell.openSettings('permissions', { section: 'executors', executorId: id });
	}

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
	{policyIdentity}
	catalog={catalog}
	catalogError={catalogError}
	catalogLoading={catalogLoading}
	onRefreshCatalog={loadCatalog}
	onReviewRule={executorId ? reviewExecutor : undefined}
	unavailable={!current?.fresh || current.writing}
	loadError={current && !current.connected ? m.script_permissions_policy_unavailable() : current?.error}
	onRefresh={current?.connected ? refresh : undefined}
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
