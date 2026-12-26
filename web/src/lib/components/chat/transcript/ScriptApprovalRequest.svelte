<script lang="ts">
	import type { PendingScriptApproval, ScriptApprovalDecision } from '$shared/script-permissions';
	import { decideScriptApproval } from '$lib/api/script-permissions';
	import type { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import ScriptApprovalCard from './ScriptApprovalCard.svelte';

	let { session, approval }: { session: ScriptPolicySession; approval: PendingScriptApproval } = $props();
	let expired = $state(false);
	let error = $state<string>();

	const decisions = $derived([
		{ value: 'allow-once' as const, label: m.chat_permission_allow_once() },
		...(approval.allowsSession
			? [{ value: 'allow-session' as const, label: m.script_approval_allow_session() }]
			: []),
		{ value: 'deny' as const, label: m.chat_permission_deny(), deny: true },
	]);

	$effect(() => {
		const remaining = Date.parse(approval.expiresAt) - Date.now();
		expired = remaining <= 0;
		if (expired) return;
		const timer = setTimeout(() => { expired = true; }, remaining);
		return () => clearTimeout(timer);
	});

	async function decide(decision: ScriptApprovalDecision): Promise<void> {
		error = undefined;
		try {
			await session.decide(approval.approvalId, decision, decideScriptApproval);
		} catch (cause) {
			error = cause instanceof Error ? cause.message : m.script_approval_changed();
		}
	}
</script>

<div class="pt-2">
	<ScriptApprovalCard
		operation={approval.operation.summary}
		details={approval.operation.details}
		workflow={approval.operation.workflow}
		{decisions}
		disabled={expired || !session.canDecide(approval.approvalId)}
		error={error ?? (expired ? m.script_approval_expired() : undefined)}
		onDecision={(decision) => void decide(decision)}
	/>
</div>
