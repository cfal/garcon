<script lang="ts">
	import { onMount } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
	import { draftFor, type PolicyDraft } from './executor-policy';
	let { executorId }: { executorId: string | null } = $props();
	let draft = $state.raw<PolicyDraft>();
	let failed = $state(false);
	const names = {
		off: m.executor_policy_off,
		'read-only': m.executor_policy_read,
		standard: m.executor_policy_standard,
		admin: m.executor_policy_admin,
		custom: m.executor_policy_custom,
	};
	onMount(() => {
		const controller = new AbortController();
		const request =
			executorId && executorId !== 'local'
				? getExecutorScriptPolicy(executorId, controller.signal)
				: getWorkspaceScriptPolicy(controller.signal);
		void request
			.then((snapshot) => {
				draft = draftFor(snapshot, executorId === null);
			})
			.catch(() => {
				failed = true;
			});
		return () => controller.abort();
	});
</script>

<p class="flex flex-wrap gap-x-2 text-xs wrap-anywhere text-muted-foreground">
	{#if draft}
		<span>{m.executor_policy_script()} · {names[draft.scriptPreset ?? 'custom']()}</span>
		<span>
			{#if executorId === 'local'}
				{m.executor_policy_local_cli()}
			{:else}
				{m.executor_policy_cli()} · {names[draft.cliPreset ?? 'custom']()}
			{/if}
		</span>
	{:else if failed}{m.executor_policy_failed()}{:else}{m.common_loading()}{/if}
</p>
