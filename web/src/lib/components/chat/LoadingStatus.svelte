<script lang="ts">
	import type { Attachment } from 'svelte/attachments';
	import { prefersReducedMotion } from 'svelte/motion';
	import * as m from '$lib/paraglide/messages.js';
	import type { GitQuickSummaryReady } from '$lib/api/git.js';
	import ComposerStatusBarFrame from './composer/ComposerStatusBarFrame.svelte';
	import type { LoadingStatus as ChatLoadingStatus } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
	import GitSummaryButton from '$lib/components/git/GitSummaryButton.svelte';
	import Square from '@lucide/svelte/icons/square';

	interface Props {
		isVisible: boolean;
		status: ChatLoadingStatus | null;
		onAbort: (() => void) | null;
		reduceMotion?: boolean;
		spinnerSelectionKey?: string | null;
		showCommit?: boolean;
		gitSummary?: GitQuickSummaryReady | null;
		gitRefreshing?: boolean;
		gitError?: string | null;
		onCommit?: (() => void) | null;
		announcementsEnabled?: boolean;
	}

	let {
		isVisible,
		status,
		onAbort,
		reduceMotion = false,
		spinnerSelectionKey = null,
		showCommit = false,
		gitSummary = null,
		gitRefreshing = false,
		gitError = null,
		onCommit = null,
		announcementsEnabled = true,
	}: Props = $props();

	const FRAME_DURATION_MS = 120;

	const SPINNER_SETS = [
		['◐', '◓', '◑', '◒'],
		['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'],
		['✶', '✷', '✸', '✹'],
	] as const;

	const spinnerKey = $derived(spinnerSelectionKey ?? '');
	const activeSpinners = $derived.by(() => {
		void spinnerKey;
		return SPINNER_SETS[Math.floor(Math.random() * SPINNER_SETS.length)];
	});

	const statusText = $derived(status?.text || m.chat_loading_thinking());
	const canInterrupt = $derived(status?.can_interrupt !== false);
	const spinnerAnimated = $derived(!reduceMotion && !prefersReducedMotion.current);

	function heldKeyframes(transforms: readonly string[]) {
		return transforms.flatMap((transform, index) => [
			{ offset: index / transforms.length, transform },
			{ offset: (index + 1) / transforms.length, transform },
		]);
	}

	function cycle(element: Element, transforms: readonly string[]): () => void {
		const animation = element.animate(heldKeyframes(transforms), {
			duration: transforms.length * FRAME_DURATION_MS,
			easing: 'linear',
			iterations: Infinity,
		});
		return () => animation.cancel();
	}

	const pulseSpinner: Attachment<HTMLElement> = (element) => {
		if (!spinnerAnimated) return;
		return cycle(element, ['scale(1.1)', 'scale(1)']);
	};

	const stepSpinnerFrames: Attachment<HTMLElement> = (element) => {
		if (!spinnerAnimated) return;
		const frameCount = activeSpinners.length;
		return cycle(
			element,
			activeSpinners.map((_, index) => `translateY(${(-100 * index) / frameCount}%)`),
		);
	};
</script>

{#if isVisible}
	<ComposerStatusBarFrame tone="processing" {announcementsEnabled}>
		<div class="flex min-w-0 items-center gap-1.5">
			<span
				class="loading-status-spinner flex-shrink-0 text-sm text-status-processing"
				aria-hidden="true"
				data-slot="loading-status-spinner"
				{@attach pulseSpinner}
			>
				<span class="loading-status-spinner-frames" {@attach stepSpinnerFrames}>
					{#each activeSpinners as frame, index (index)}
						<span>{frame}</span>
					{/each}
				</span>
			</span>
			<span class="truncate text-sm font-medium text-foreground">{statusText}...</span>
		</div>

		{#if showCommit || (canInterrupt && onAbort)}
			<div class="flex shrink-0 items-center gap-2">
				{#if showCommit && onCommit}
					<GitSummaryButton
						summary={gitSummary}
						isRefreshing={gitRefreshing}
						lastError={gitError}
						{onCommit}
					/>
				{/if}
				{#if canInterrupt && onAbort}
					<button
						type="button"
						onclick={onAbort}
						aria-label={m.chat_loading_stop()}
						title={m.chat_loading_stop()}
						class="inline-flex h-7 flex-shrink-0 items-center gap-1.5 rounded-md border border-border bg-background/70 px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
					>
						<Square class="size-3" aria-hidden="true" />
						<span class="hidden sm:inline">{m.chat_loading_stop()}</span>
					</button>
				{/if}
			</div>
		{/if}
	</ComposerStatusBarFrame>
{/if}

<style>
	.loading-status-spinner {
		display: inline-block;
		height: 1lh;
		overflow: hidden;
	}

	.loading-status-spinner-frames {
		display: flex;
		flex-direction: column;
		align-items: center;
	}

	.loading-status-spinner-frames > span {
		height: 1lh;
	}
</style>
