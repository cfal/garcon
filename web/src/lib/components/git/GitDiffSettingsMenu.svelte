<script lang="ts">
	import { fontSizeLabel, typographySizeLabel } from '$lib/components/shared/typography-labels.js';
	import * as Popover from '$lib/components/ui/popover';
	import * as Select from '$lib/components/ui/select';
	import { Button } from '$lib/components/ui/button';
	import {
		TYPOGRAPHY_SIZE_OPTIONS,
		parseFontSizePreference,
		type FontSizePreference,
	} from '$lib/theme/typography.js';
	import Settings from '@lucide/svelte/icons/settings';
	import type { DiffMode } from '$lib/git/workbench/git-workbench-types.js';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		diffMode: DiffMode;
		contextLines: number;
		diffFontSize: FontSizePreference;
		onSetDiffMode: (mode: DiffMode) => void;
		onSetContextLines: (lines: number) => boolean | void;
		onSetDiffFontSize: (size: FontSizePreference) => void;
	}

	let {
		diffMode,
		contextLines,
		diffFontSize,
		onSetDiffMode,
		onSetContextLines,
		onSetDiffFontSize,
	}: Props = $props();

	const CONTEXT_OPTIONS = ['3', '5', '10', '20'];
	let popoverOpen = $state(false);
	let contextChangeBlocked = $state(false);

	function handleOpenChange(open: boolean): void {
		popoverOpen = open;
		if (open) contextChangeBlocked = false;
	}

	function handleContextLines(value: string | undefined): void {
		if (!value) return;
		contextChangeBlocked = onSetContextLines(Number(value)) === false;
	}
</script>

<Popover.Root open={popoverOpen} onOpenChange={handleOpenChange}>
	<Popover.Trigger>
		<Button
			variant="ghost"
			size="icon-sm"
			aria-label={m.git_diff_settings()}
			title={m.git_diff_settings()}
		>
			<Settings class="w-4 h-4" />
		</Button>
	</Popover.Trigger>

	<Popover.Content class="w-72 max-w-[calc(var(--app-width,100vw)-16px)] p-0" align="end" sideOffset={8}>
		<div class="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5">
			<div class="text-sm font-medium text-foreground">{m.git_diff_font_size()}</div>
			<Select.Root
				type="single"
				value={diffFontSize}
				onValueChange={(v) => {
					if (v) onSetDiffFontSize(parseFontSizePreference(v));
				}}
			>
				<Select.Trigger
					class="data-[size=sm]:h-auto min-h-8 w-auto max-w-full py-1 whitespace-normal"
					aria-label={m.git_diff_font_size()}
					size="sm"
				>
					{typographySizeLabel('code-diff', diffFontSize)}
				</Select.Trigger>
				<Select.Content>
					{#each TYPOGRAPHY_SIZE_OPTIONS as size (size)}
						<Select.Item value={size} label={fontSizeLabel(size, 'code-diff')}
							>{fontSizeLabel(size, 'code-diff')}</Select.Item
						>
					{/each}
				</Select.Content>
			</Select.Root>
		</div>

		<div class="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5">
			<div class="text-sm font-medium text-foreground">{m.git_diff_mode()}</div>
			<Select.Root
				type="single"
				value={diffMode}
				onValueChange={(v) => {
					if (v) onSetDiffMode(v as DiffMode);
				}}
			>
				<Select.Trigger
					class="data-[size=sm]:h-auto min-h-8 w-auto max-w-full py-1 whitespace-normal"
					aria-label={m.git_diff_mode()}
					size="sm"
				>
					{diffMode === 'unified' ? m.git_diff_unified() : m.git_diff_split()}
				</Select.Trigger>
				<Select.Content>
					<Select.Item value="unified" label={m.git_diff_unified()}
						>{m.git_diff_unified()}</Select.Item
					>
					<Select.Item value="split" label={m.git_diff_split()}>{m.git_diff_split()}</Select.Item>
				</Select.Content>
			</Select.Root>
		</div>

		<div class="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5">
			<div class="text-sm font-medium text-foreground">{m.git_diff_context_lines()}</div>
			<Select.Root type="single" value={String(contextLines)} onValueChange={handleContextLines}>
				<Select.Trigger
					class="data-[size=sm]:h-auto min-h-8 w-auto max-w-full py-1 whitespace-normal"
					aria-label={m.git_diff_context_lines()}
					size="sm"
				>
					{m.git_diff_lines({ count: contextLines })}
				</Select.Trigger>
				<Select.Content>
					{#each CONTEXT_OPTIONS as n (n)}
						<Select.Item value={n} label={m.git_diff_lines({ count: n })}
							>{m.git_diff_lines({ count: n })}</Select.Item
						>
					{/each}
				</Select.Content>
			</Select.Root>
		</div>
		{#if contextChangeBlocked}
			<p class="px-4 pb-3 text-xs text-destructive" role="status">
				{m.git_comment_finish_before_context_change()}
			</p>
		{/if}
	</Popover.Content>
</Popover.Root>
