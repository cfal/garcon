<script lang="ts">
	import ChatEventCard from '../transcript/rows/ChatEventCard.svelte';
	import HighlightedCodeText from '$lib/components/rich-text/HighlightedCodeText.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import ChatToolCopyButton from './ChatToolCopyButton.svelte';
	import type { ToolInlineAction } from '$lib/chat/tools/tool-display-contract.js';

	interface OneLineDisplayProps {
		toolName: string;
		label?: string;
		value: string;
		secondary?: string;
		pattern?: string;
		action?: ToolInlineAction;
		onAction?: () => void;
		style?: string;
		wrapText?: boolean;
		language?: string;
		colorScheme?: {
			primary?: string;
			secondary?: string;
			background?: string;
			border?: string;
		};
		resultId?: string;
	}

	const DEFAULT_SCHEME = {
		primary: 'text-foreground',
		secondary: 'text-muted-foreground',
		background: '',
		border: 'border-border',
	};

	let {
		toolName,
		label,
		value,
		secondary,
		pattern,
		action = 'none',
		onAction,
		style,
		wrapText = false,
		language,
		colorScheme = DEFAULT_SCHEME,
		resultId,
	}: OneLineDisplayProps = $props();

	let isTerminal = $derived(style === 'terminal');
	let displayName = $derived(value.split('/').pop() || value);
</script>

{#snippet resultJumpIcon()}
	<svg class="h-3 w-3" fill="none" stroke="currentColor" viewBox="0 0 24 24">
		<path
			stroke-linecap="round"
			stroke-linejoin="round"
			stroke-width="2"
			d="M19 9l-7 7-7-7"
		/>
	</svg>
{/snippet}

<div class="group my-0.5">
	{#if isTerminal}
		<ChatEventCard variant="bash" compact>
			{#snippet body()}
				<div class="mb-1.5 flex items-center gap-1.5 min-w-0">
					<span class="text-[11px] font-medium text-muted-foreground tracking-wide"
						>{label || toolName}</span
					>
					{#if action === 'copyValue'}
						<ChatToolCopyButton {value} />
					{/if}
				</div>
				<code
					class="typography-chat-code code-highlight block text-xs leading-[1.25] text-foreground font-mono {wrapText
						? 'whitespace-pre-wrap break-all wrap-anywhere'
						: 'truncate'}"
				>
					<HighlightedCodeText text={value} {language} />
				</code>
				{#if secondary}
					<div class="mt-0.5">
						<span class="text-[11px] text-muted-foreground italic">
							{secondary}
						</span>
					</div>
				{/if}
			{/snippet}
		</ChatEventCard>
	{:else if action === 'openFile'}
		<ChatEventCard variant="default" compact>
			{#snippet body()}
				<div class="min-w-0">
					<div class="flex items-center gap-1.5 min-w-0">
						<span class="text-xs text-muted-foreground flex-shrink-0">{label || toolName}</span>
						<button
							type="button"
							onclick={onAction}
							class="text-xs text-primary hover:text-primary/80 font-mono hover:underline transition-colors truncate"
							title={value}
						>
							{displayName}
						</button>
					</div>
					{#if secondary}
						<div class="mt-0.5 text-[11px] text-muted-foreground break-words">{secondary}</div>
					{/if}
				</div>
			{/snippet}
		</ChatEventCard>
	{:else if action === 'jumpToResult'}
		<ChatEventCard variant="default" compact>
			{#snippet body()}
				<div class="min-w-0">
					<div class="flex items-start gap-2 min-w-0">
						<div class="min-w-0 flex-1">
							<div class="flex items-center gap-1.5 min-w-0">
								<span class="text-xs text-muted-foreground flex-shrink-0">{label || toolName}</span>
								<span class="text-xs font-medium truncate min-w-0 {colorScheme.primary}">
									{value}
								</span>
							</div>
						</div>
						{#if resultId}
							<a
								href={`#${resultId}`}
								class="flex-shrink-0 text-[11px] text-primary hover:text-primary/80 transition-colors flex items-center gap-0.5 mt-0.5"
								aria-label={m.chat_tool_display_jump_to_results()}
							>
								{@render resultJumpIcon()}
							</a>
						{:else}
							<span
								class="invisible mt-0.5 flex flex-shrink-0 items-center gap-0.5 text-[11px]"
								data-chat-tool-result-placeholder
								aria-hidden="true"
							>
								{@render resultJumpIcon()}
							</span>
						{/if}
					</div>
					{#if secondary}
						<div class="mt-0.5 text-[11px] text-muted-foreground break-words">{secondary}</div>
					{/if}
				</div>
			{/snippet}
		</ChatEventCard>
	{:else}
		<ChatEventCard variant="default" compact>
			{#snippet body()}
				<div class="min-w-0">
					<div class="flex items-center gap-1.5 min-w-0">
						{#if label || toolName}
							<span class="text-xs text-muted-foreground flex-shrink-0">{label || toolName}</span>
						{/if}
						<span
							class="text-xs font-mono {wrapText
								? 'whitespace-pre-wrap break-all'
								: 'truncate'} flex-1 min-w-0 {colorScheme.primary}"
						>
							{value}
						</span>
						{#if action === 'copyValue'}
							<ChatToolCopyButton {value} />
						{/if}
					</div>
					{#if pattern}
						<div class="mt-0.5 flex items-center gap-1.5 min-w-0">
							<span
								class="text-xs font-mono {wrapText
									? 'whitespace-pre-wrap break-all'
									: 'truncate'} flex-1 min-w-0 {colorScheme.primary}"
							>
								{m.chat_tool_pattern({ pattern })}
							</span>
						</div>
					{:else if secondary}
						<span class="text-[11px] {colorScheme.secondary} italic flex-shrink-0">
							{secondary}
						</span>
					{/if}
				</div>
			{/snippet}
		</ChatEventCard>
	{/if}
</div>
