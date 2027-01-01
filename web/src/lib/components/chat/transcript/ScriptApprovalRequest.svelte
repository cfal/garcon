<script lang="ts">
	import type { PendingScriptApproval, ScriptApprovalDecision } from '$shared/script-permissions';
	import { decideScriptApproval } from '$lib/api/script-permissions';
	import type { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { snippetPresentation } from './snippet-approval.js';
	import ScriptApprovalCard from './ScriptApprovalCard.svelte';

	let { session, approval }: { session: ScriptPolicySession; approval: PendingScriptApproval } = $props();
	let error = $state<string>();

	const snippet = $derived(approval.operation.snippet && snippetPresentation(approval.operation.snippet));
	const presentation = $derived(snippet ?? approval.operation);
	const decisions = $derived([
		{ value: 'allow-once' as const, label: m.chat_permission_allow_once() },
		...(approval.allowsSession
			? [{ value: 'allow-session' as const, label: m.script_approval_allow_session() }]
			: []),
		{ value: 'deny' as const, label: m.chat_permission_deny(), deny: true },
	]);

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
		operation={presentation.summary}
		{snippet}
		requestedAt={approval.requestedAt}
		details={approval.automaticTurn ? [m.script_approval_automatic_turn(), ...presentation.details] : presentation.details}
		workflow={approval.operation.workflow}
		{decisions}
		disabled={!session.canDecide(approval.approvalId)}
		{error}
		onDecision={(decision) => void decide(decision)}
	/>
</div>
