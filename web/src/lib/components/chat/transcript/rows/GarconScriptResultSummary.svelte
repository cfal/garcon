<script lang="ts">
	import type { ConversationDisclosureStatePort } from '../conversation-feed-item-state.svelte.js';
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
	import type { ResolveChatReference } from '$lib/chat/transcript/chat-reference.js';
	import { readableText } from '../visible-text.js';
	import ScriptEffects from './ScriptEffects.svelte';

	let { content, disclosureState, resolveChatReference, singleToolHeader = false }: {
		content: ScriptResultContent;
		singleToolHeader?: boolean;
		disclosureState?: ConversationDisclosureStatePort;
		resolveChatReference?: ResolveChatReference;
	} = $props();

	const navigation = hasScriptPermissionDenialNavigation()
		? getScriptPermissionDenialNavigation()
		: undefined;

	let root = $state<HTMLDivElement | null>(null);
	const panelChatId = $derived(scriptPermissionDenialPanelChatId(root));

	const hasList = $derived(Boolean(content.effects?.length));
	const showStatus = $derived(content.status === 'ok'
		? !(hasList && content.returnKind === 'silent')
		: !singleToolHeader);
	const showCount = $derived(!hasList && (content.effectCount > 0 || (content.status === 'error' && !content.message)));

	const denialLabel = $derived.by(() => {
		const cause: DenialCause | undefined = content.denialCause;
		if (!cause) return undefined;
		switch (cause) {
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

	function openExecutorPermissions(): void {
		navigation?.openExecutorPermissions(content.executorId);
	}

	function openRulePermissions(event: MouseEvent): void {
		const origin = event.currentTarget;
		if (navigation && origin instanceof HTMLElement) navigation.openRule(content, origin);
	}
</script>

<div bind:this={root} data-garcon-script-result={content.status} class="min-w-0 space-y-1">
	{#if showStatus}
		<p class="text-xs font-medium text-foreground" data-script-result-status>{scriptResultStatusLabel(content)}</p>
	{/if}
	{#if content.message}
		<p class="wrap-anywhere whitespace-pre-wrap text-xs text-foreground">{readableText(content.message)}</p>
	{/if}
	{#if content.status === 'unknown' && !hasList}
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
	{#if content.denialCause === 'executor-limit' && executorDestination}
		<Button
			type="button"
			variant="link"
			size="sm"
			class="h-auto px-0 py-0 text-xs text-interactive-accent"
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
			class="h-auto px-0 py-0 text-xs text-interactive-accent"
			data-script-denial-action="rule"
			onclick={openRulePermissions}
		>
			{m.settings_permissions_denial_rule_action()}
		</Button>
	{/if}
	{#if content.code || content.line !== undefined || showCount}
		<ul class="flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
			{#if content.code}<li class="wrap-anywhere font-mono">{content.code}</li>{/if}
			{#if content.line !== undefined}<li>{m.script_tool_line({ line: content.line })}</li>{/if}
			{#if showCount}
				<li data-script-effects>{m.script_tool_effects({ count: content.effectCount })}</li>
			{/if}
		</ul>
	{/if}
	{#if content.effects?.length}
		<ScriptEffects {disclosureState} effects={content.effects} unknown={content.status === 'unknown'} {resolveChatReference} />
	{/if}
</div>
