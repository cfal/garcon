<script lang="ts">
	import {
		parseGarconScriptResultContent,
		type GarconScriptToolUseMessage,
		type GarconScriptUpdateMessage,
	} from '$shared/chat-types';
	import * as m from '$lib/paraglide/messages.js';
	import HighlightedCodeText from '$lib/components/rich-text/HighlightedCodeText.svelte';
	import ChatEventCard from '../transcript/rows/ChatEventCard.svelte';
	import GarconScriptResultSummary from '../transcript/rows/GarconScriptResultSummary.svelte';
	import GarconScriptUpdateSummary from '../transcript/rows/GarconScriptUpdateSummary.svelte';
	import {
		scriptCommandStatus,
		scriptCommandStatusLabel,
		type ScriptActivityState,
	} from '../transcript/script-command-status.js';
	import ChatToolCopyButton from './ChatToolCopyButton.svelte';

	interface Props {
		toolMessage: GarconScriptToolUseMessage;
		label: string;
		anchorId?: string;
		toolResult?: Record<string, unknown>;
		updates?: readonly GarconScriptUpdateMessage[];
		activityState: ScriptActivityState;
		requestViewId?: string | null;
		requestOrdinal?: number;
		showStatus: boolean;
	}

	let {
		toolMessage,
		label,
		anchorId,
		toolResult,
		updates = [],
		activityState,
		requestViewId = null,
		requestOrdinal,
		showStatus,
	}: Props = $props();

	const code = $derived('unavailable' in toolMessage.source ? null : toolMessage.source.code);
	const placeholderLabel = $derived.by(() => {
		const source = toolMessage.source;
		if (!('unavailable' in source)) return '';
		if (source.unavailable === 'redacted') return m.script_tool_source_redacted();
		return source.unavailable === 'rejected' && source.code
			? `${m.script_tool_unavailable()} (${source.code})`
			: m.script_tool_unavailable();
	});
	const result = $derived(toolResult ? parseGarconScriptResultContent(toolResult.content) : null);
	const status = $derived(
		showStatus
			? scriptCommandStatus(
					activityState,
					{ toolId: toolMessage.toolId, requestViewId, requestOrdinal },
					result,
				)
			: null,
	);
	const pendingStatus = $derived(status?.kind === 'terminal' ? null : status);
</script>

<div id={anchorId} class="group my-0.5 scroll-mt-16" data-garcon-script-tool>
	<ChatEventCard variant="bash" compact>
		{#snippet body()}
			<div class="mb-1.5 flex min-w-0 items-center gap-1.5">
				<span class="text-[11px] font-medium text-muted-foreground tracking-wide">{label}</span>
				{#if code}
					<ChatToolCopyButton value={code} />
				{/if}
			</div>
			{#if code !== null}
				<code
					class="typography-chat-code code-highlight block whitespace-pre-wrap break-all wrap-anywhere font-mono text-xs leading-[1.25] text-foreground"
					><HighlightedCodeText text={code} language="python" /></code
				>
			{:else}
				<p class="wrap-anywhere text-xs text-muted-foreground">{placeholderLabel}</p>
			{/if}
			{#if result || pendingStatus || updates.length > 0}
				<div class="mt-2 space-y-1.5 border-t border-border pt-2" data-garcon-script-outcome>
					{#if result}
						<GarconScriptResultSummary content={result} />
					{:else if pendingStatus}
						<p
							class="text-xs text-muted-foreground"
							data-script-command-status={pendingStatus.kind === 'active'
								? pendingStatus.phase
								: pendingStatus.kind}
						>
							{scriptCommandStatusLabel(pendingStatus)}
						</p>
					{/if}
					{#if updates.length > 0}
						<div class="space-y-1" data-garcon-script-updates>
							{#each updates as update, index (index)}
								<GarconScriptUpdateSummary {update} />
							{/each}
						</div>
					{/if}
				</div>
			{/if}
		{/snippet}
	</ChatEventCard>
	{#if status}
		<span class="sr-only" role="status" aria-live="polite" aria-atomic="true" data-script-command-announcement>
			{m.script_tool_status_announcement({ status: scriptCommandStatusLabel(status) })}
		</span>
	{/if}
</div>
