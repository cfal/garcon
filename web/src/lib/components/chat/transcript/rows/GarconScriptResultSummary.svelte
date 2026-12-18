<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import type { ScriptResultContent } from '$shared/chat-types';
	import type { DenialCause } from '$shared/script-permissions';
	import {
		getScriptPermissionDenialNavigation,
		hasScriptPermissionDenialNavigation,
		scriptPermissionDenialPanelChatId,
	} from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
	import { scriptResultStatusLabel } from '../script-command-status.js';

	let { content }: { content: ScriptResultContent } = $props();

	const navigation = hasScriptPermissionDenialNavigation()
		? getScriptPermissionDenialNavigation()
		: undefined;

	let root = $state<HTMLDivElement | null>(null);
	const panelChatId = $derived(scriptPermissionDenialPanelChatId(root));

	const statusLabel = $derived(scriptResultStatusLabel(content));

	const denialLabel = $derived.by(() => {
		const cause: DenialCause | undefined = content.denialCause;
		if (!cause) return undefined;
		switch (cause) {
			case 'workspace-disabled':
				return m.script_denial_workspace_disabled();
			case 'executor-limit':
				return m.script_denial_executor_limit();
			case 'turn-profile':
				return m.script_denial_turn_profile();
			case 'rule':
				return m.script_denial_rule();
		}
	});

	const executorDestination = $derived(
		navigation && content.denialCause === 'executor-limit'
			? navigation.executorDestination(content.executorId)
			: null,
	);

	const ruleAvailable = $derived(
		navigation !== undefined &&
			content.denialCause === 'rule' &&
			navigation.ruleScopeMatches(content, panelChatId),
	);

	const denialGuidance = $derived.by(() => {
		const cause: DenialCause | undefined = content.denialCause;
		if (!cause) return undefined;
		switch (cause) {
			case 'workspace-disabled':
				return m.script_denial_workspace_disabled_guidance();
			case 'executor-limit':
				if (!navigation) return undefined;
				return executorDestination
					? m.settings_permissions_denial_executor_guidance({
							executor: executorDestination.label,
						})
					: m.settings_permissions_denial_executor_unavailable();
			case 'turn-profile':
				return m.script_denial_turn_profile_guidance();
			case 'rule':
				return m.settings_permissions_denial_rule_guidance();
		}
	});

	function openScriptPermissions(): void {
		navigation?.openScriptPermissions();
	}

	function openExecutorPermissions(): void {
		navigation?.openExecutorPermissions(content.executorId);
	}

	function openRulePermissions(event: MouseEvent): void {
		const origin = event.currentTarget;
		if (navigation && origin instanceof HTMLElement) navigation.openRule(content, origin);
	}
</script>

<div bind:this={root} data-garcon-script-result={content.status} class="min-w-0 space-y-1">
	<p class="text-xs font-medium text-foreground" data-script-result-status>{statusLabel}</p>
	{#if content.status === 'unknown'}
		<p class="text-xs text-muted-foreground">{m.script_tool_unknown_effects_warning()}</p>
	{/if}
	{#if denialLabel}
		<p class="wrap-anywhere text-xs text-foreground" data-script-denial-label={content.denialCause}>
			{denialLabel}
		</p>
	{/if}
	{#if denialGuidance}
		<p class="wrap-anywhere text-xs text-muted-foreground" data-script-denial-guidance={content.denialCause}>
			{denialGuidance}
		</p>
	{/if}
	{#if content.denialCause === 'workspace-disabled' && navigation}
		<Button
			type="button"
			variant="link"
			size="sm"
			class="h-auto px-0 py-0 text-xs"
			data-script-denial-action="workspace-disabled"
			onclick={openScriptPermissions}
		>
			{m.settings_permissions_denial_workspace_action()}
		</Button>
	{:else if content.denialCause === 'executor-limit' && executorDestination}
		<Button
			type="button"
			variant="link"
			size="sm"
			class="h-auto px-0 py-0 text-xs"
			data-script-denial-action="executor-limit"
			onclick={openExecutorPermissions}
		>
			{m.settings_permissions_denial_executor_action({ executor: executorDestination.label })}
		</Button>
	{:else if ruleAvailable}
		<Button
			type="button"
			variant="link"
			size="sm"
			class="h-auto px-0 py-0 text-xs"
			data-script-denial-action="rule"
			onclick={openRulePermissions}
		>
			{m.settings_permissions_denial_rule_action()}
		</Button>
	{/if}
	{#if content.code || content.line !== undefined || content.effectCount > 0 || content.status === 'error'}
		<ul class="flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
			{#if content.code}<li class="wrap-anywhere font-mono">{content.code}</li>{/if}
			{#if content.line !== undefined}<li>{m.script_tool_line({ line: content.line })}</li>{/if}
			{#if content.effectCount > 0 || content.status === 'error'}
				<li data-script-effects>{m.script_tool_effects({ count: content.effectCount })}</li>
			{/if}
		</ul>
	{/if}
</div>
