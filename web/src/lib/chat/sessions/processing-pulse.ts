import type { Attachment } from 'svelte/attachments';

export function processingPulsePhaseMs(durationMs: number, nowMs: number): number {
	if (!Number.isFinite(durationMs) || durationMs <= 0) return 0;
	return nowMs % durationMs;
}

function alignProcessingPulse(element: HTMLElement): void {
	let fallbackMs: number | undefined;
	for (const animation of element.getAnimations()) {
		if (animation.currentTime === null) continue;
		const durationMs = Number(animation.effect?.getComputedTiming().duration);
		const timelineMs = animation.timeline?.currentTime;
		const hasTimeline = typeof timelineMs === 'number' && Number.isFinite(timelineMs);
		const nowMs = hasTimeline ? timelineMs : (fallbackMs ??= performance.now());
		const phaseMs = processingPulsePhaseMs(durationMs, nowMs);
		if (hasTimeline && animation.playState === 'running' && animation.playbackRate === 1) {
			animation.startTime = timelineMs - phaseMs;
		} else {
			animation.currentTime = phaseMs;
		}
	}
}

export const attachProcessingPulse: Attachment<HTMLElement> = (element) => {
	const handleAnimationStart = (event: AnimationEvent) => {
		if (event.target === element) alignProcessingPulse(element);
	};

	element.addEventListener('animationstart', handleAnimationStart);
	alignProcessingPulse(element);

	return () => element.removeEventListener('animationstart', handleAnimationStart);
};
