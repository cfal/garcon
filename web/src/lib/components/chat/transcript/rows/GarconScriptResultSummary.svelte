<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import type { ScriptResultContent } from '$shared/chat-types';
	import type { DenialCause } from '$shared/script-permissions';
	import { scriptResultStatusLabel } from '../script-command-status.js';

	let { content }: { content: ScriptResultContent } = $props();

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

	const denialGuidance = $derived.by(() => {
		const cause: DenialCause | undefined = content.denialCause;
		if (!cause) return undefined;
		switch (cause) {
			case 'workspace-disabled':
				return m.script_denial_workspace_disabled_guidance();
			case 'executor-limit':
				return m.script_denial_executor_limit_guidance();
			case 'turn-profile':
				return m.script_denial_turn_profile_guidance();
			case 'rule':
				return m.script_denial_rule_guidance();
		}
	});
</script>

<div data-garcon-script-result={content.status} class="min-w-0 space-y-1">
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
