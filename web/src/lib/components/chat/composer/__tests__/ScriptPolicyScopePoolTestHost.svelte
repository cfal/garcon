<script lang="ts">
	import { untrack } from 'svelte';
	import ScriptPolicyScope from '$lib/components/permissions/ScriptPolicyScope.svelte';
	import { setWs } from '$lib/context';
	import type { ScriptPolicySession, ScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import type { WsConnection } from '$lib/ws/connection.svelte.js';

	let { connection }: { connection: WsConnection } = $props();
	setWs(untrack(() => connection));
	const target: ScriptPolicyTarget = {
		chatId: 'chat-1',
		transcriptViewId: 'view-1',
		agentOwnershipEpoch: 'epoch-1',
	};
	let first = $state.raw<ScriptPolicySession | null>(null);
	let second = $state.raw<ScriptPolicySession | null>(null);
	let firstActive = $state(true);
	let secondActive = $state(true);

	function publishFirst(session: ScriptPolicySession | null): void {
		first = session;
	}

	function publishSecond(session: ScriptPolicySession | null): void {
		second = session;
	}

	export function stopFirst(): void {
		firstActive = false;
	}

	export function stopSecond(): void {
		secondActive = false;
	}
</script>

<ScriptPolicyScope {target} active={firstActive} authorityKey="local" onSession={publishFirst} />
<ScriptPolicyScope {target} active={secondActive} authorityKey="local" onSession={publishSecond} />
<div data-testid="policy-scope-shared">{String(first !== null && first === second)}</div>
<div data-testid="policy-scope-first">{String(first !== null)}</div>
<div data-testid="policy-scope-second">{String(second !== null)}</div>
