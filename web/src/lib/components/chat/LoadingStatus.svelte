<script lang="ts">
	import type { Attachment } from 'svelte/attachments';
	import { prefersReducedMotion } from 'svelte/motion';
	import * as m from '$lib/paraglide/messages.js';
	import type { LoadingStatus as ChatLoadingStatus } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';

	interface Props {
		isVisible: boolean;
		status: ChatLoadingStatus | null;
		reduceMotion?: boolean;
		visuallyHidden?: boolean;
		spinnerSelectionKey?: string | null;
	}

	let { isVisible, status, reduceMotion = false, visuallyHidden = false, spinnerSelectionKey = null }: Props = $props();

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
	<div class={visuallyHidden ? 'sr-only' : 'flex min-w-0 flex-1 items-center gap-1.5'}>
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
