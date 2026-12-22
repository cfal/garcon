<script module lang="ts">
	import { untrack } from 'svelte';
	import { getChatScriptPolicy } from '$lib/api/script-permissions';
	import { subscribeScriptPolicyEvents } from '$lib/chat/conversation/script-policy-events';
	import { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import type { ScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import type { WsConnection } from '$lib/ws/connection.svelte.js';

	interface PolicyScopeConsumer {
		isCurrent: () => boolean;
		onSession: (session: ScriptPolicySession | null) => void;
	}

	interface SharedPolicyScope {
		session: ScriptPolicySession;
		consumers: Set<PolicyScopeConsumer>;
		lifecycle: { current: boolean };
		connected: boolean | null;
		unsubscribe: () => void;
		handleVisibility: () => void;
	}

	const scopes = new WeakMap<WsConnection, Map<string, SharedPolicyScope>>();

	function policyScopeKey(target: ScriptPolicyTarget, authorityKey: string | number | undefined): string {
		return JSON.stringify([
			target.chatId,
			target.transcriptViewId,
			target.agentOwnershipEpoch,
			authorityKey ?? null,
		]);
	}

	function updateConnection(ws: WsConnection, scope: SharedPolicyScope): void {
		const connected = ws.isConnected && document.visibilityState !== 'hidden';
		if (scope.connected === connected) return;
		scope.connected = connected;
		scope.session.setConnected(connected);
	}

	function acquirePolicyScope(
		ws: WsConnection,
		target: ScriptPolicyTarget,
		authorityKey: string | number | undefined,
		consumer: PolicyScopeConsumer,
	): () => void {
		const key = policyScopeKey(target, authorityKey);
		const existingTargets = scopes.get(ws);
		const byTarget = existingTargets ?? new Map<string, SharedPolicyScope>();
		if (!existingTargets) scopes.set(ws, byTarget);
		let scope = byTarget.get(key);
		if (!scope) {
			const consumers = new Set<PolicyScopeConsumer>();
			const lifecycle = { current: true };
			const session = new ScriptPolicySession(
				target,
				getChatScriptPolicy,
				() => lifecycle.current && [...consumers].some((entry) => entry.isCurrent()),
			);
			const created: SharedPolicyScope = {
				session,
				consumers,
				lifecycle,
				connected: null,
				unsubscribe: () => {},
				handleVisibility: () => {},
			};
			created.unsubscribe = subscribeScriptPolicyEvents(
				ws,
				target.chatId,
				() => void session.refresh(),
				() => updateConnection(ws, created),
			);
			created.handleVisibility = () => updateConnection(ws, created);
			document.addEventListener('visibilitychange', created.handleVisibility);
			byTarget.set(key, created);
			scope = created;
		}
		const current = scope;
		current.consumers.add(consumer);
		untrack(() => {
			consumer.onSession(current.session);
			updateConnection(ws, current);
		});
		return () => {
			current.consumers.delete(consumer);
			consumer.onSession(null);
			if (current.consumers.size > 0) {
				updateConnection(ws, current);
				return;
			}
			current.unsubscribe();
			document.removeEventListener('visibilitychange', current.handleVisibility);
			current.lifecycle.current = false;
			current.session.dispose();
			byTarget.delete(key);
			if (byTarget.size === 0) scopes.delete(ws);
		};
	}
</script>

<script lang="ts">
	import { getWs } from '$lib/context';

	let { target, active, onSession, authorityKey }: {
		target: ScriptPolicyTarget;
		active: boolean;
		onSession: (session: ScriptPolicySession | null) => void;
		authorityKey?: string | number;
	} = $props();

	const ws = getWs();
	const chatId = $derived(target.chatId);
	const view = $derived(target.transcriptViewId);
	const owner = $derived(target.agentOwnershipEpoch);

	$effect(() => {
		const capturedAuthority = authorityKey;
		if (!active || !chatId || view === '' || !owner) return;
		const captured = { chatId, transcriptViewId: view, agentOwnershipEpoch: owner };
		return acquirePolicyScope(ws, captured, capturedAuthority, {
			isCurrent: () =>
				active && chatId === captured.chatId && view === captured.transcriptViewId &&
				owner === captured.agentOwnershipEpoch && authorityKey === capturedAuthority,
			onSession,
		});
	});
</script>
