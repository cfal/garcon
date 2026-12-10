<script lang="ts">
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

	const SPINNER_SETS = [
		['\u25D0', '\u25D3', '\u25D1', '\u25D2'],
		[
			'\u280B',
			'\u2819',
			'\u2839',
			'\u2838',
			'\u283C',
			'\u2834',
			'\u2826',
			'\u2827',
			'\u2807',
			'\u280F',
		],
		['\u2736', '\u2737', '\u2738', '\u2739'],
	] as const;

	// Each processing period mounts a fresh indicator. The primitive key gates
	// the random pick so only a chat switch re-rolls the set while mounted.
	const spinnerKey = $derived(spinnerSelectionKey ?? '');
	const activeSpinners = $derived.by(() => {
		void spinnerKey;
		return SPINNER_SETS[Math.floor(Math.random() * SPINNER_SETS.length)];
	});

	const statusText = $derived(status?.text || m.chat_loading_thinking());
	const canInterrupt = $derived(status?.can_interrupt !== false);
</script>

{#if isVisible}
	<ComposerStatusBarFrame tone="processing" {announcementsEnabled}>
		<div class="flex min-w-0 items-center gap-1.5">
			<span
				class="loading-status-spinner flex-shrink-0 text-sm text-status-processing"
				class:loading-status-spinner-animated={!reduceMotion}
				style:--loading-status-frame-count={activeSpinners.length}
				aria-hidden="true"
				data-slot="loading-status-spinner"
			>
				<span class="loading-status-spinner-frames">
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
		height: 1.25rem;
		overflow: hidden;
		line-height: 1.25rem;
	}

	.loading-status-spinner-frames {
		display: flex;
		flex-direction: column;
		align-items: center;
	}

	/* Fallback glyph fonts can grow a line box, so each frame is pinned to the
	   clip height to keep the stepped translation aligned with the frames. */
	.loading-status-spinner-frames > span {
		height: 1.25rem;
	}

	/* Transform-only keyframes stay on the compositor, so long main-thread
	   tasks do not freeze the spinner the way a timer-driven frame index did. */
	@keyframes loading-status-frames {
		to {
			transform: translateY(-100%);
		}
	}

	@keyframes loading-status-pulse {
		0% {
			scale: 1.1;
		}

		50%,
		100% {
			scale: 1;
		}
	}

	@media (prefers-reduced-motion: no-preference) {
		.loading-status-spinner-animated {
			animation: loading-status-pulse 240ms step-end infinite;
		}

		.loading-status-spinner-animated .loading-status-spinner-frames {
			animation: loading-status-frames calc(var(--loading-status-frame-count) * 120ms)
				steps(var(--loading-status-frame-count), end) infinite;
		}
	}
</style>
