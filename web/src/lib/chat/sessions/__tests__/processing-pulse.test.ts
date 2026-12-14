import { afterEach, expect, it, vi } from 'vitest';
import { attachProcessingPulse } from '../processing-pulse.js';

afterEach(() => {
	vi.restoreAllMocks();
});

function pulse(
	timeline: unknown,
	overrides: Partial<
		Pick<Animation, 'currentTime' | 'playState' | 'playbackRate' | 'pending'>
	> = {},
) {
	const element = document.createElement('div');
	const animation = {
		currentTime: 0,
		startTime: null,
		playState: 'running',
		playbackRate: 1,
		pending: false,
		...overrides,
		timeline,
		effect: { getComputedTiming: () => ({ duration: 2400 }) },
	} as Animation;
	element.getAnimations = () => [animation];
	attachProcessingPulse(element);
	return { element, animation };
}

it('keeps staggered pulses in phase when animationstart is delayed within a frame', () => {
	const clock = vi.spyOn(performance, 'now').mockReturnValue(2500);
	const timeline = { currentTime: 2500 };
	const composer = pulse(timeline);
	expect(composer.animation.startTime).toBe(2400);

	timeline.currentTime += 600;
	clock.mockReturnValue(timeline.currentTime);
	const agents = pulse(timeline);
	agents.animation.startTime = timeline.currentTime;

	clock.mockReturnValue(timeline.currentTime + 336);
	agents.element.dispatchEvent(new Event('animationstart'));
	expect(agents.animation.startTime).toBe(composer.animation.startTime);
});

it('anchors pending play to the cycle boundary before the animation is ready', () => {
	vi.spyOn(performance, 'now').mockReturnValue(3100);
	const { animation } = pulse({ currentTime: 2900 }, { pending: true });
	expect(animation.startTime).toBe(2400);
});

it.each([{ playState: 'paused' as const }, { playbackRate: 0 }, { playbackRate: 2 }])(
	'sets the current phase without changing the start time for %j',
	(overrides) => {
		const { animation } = pulse({ currentTime: 2900 }, overrides);
		expect(animation.startTime).toBeNull();
		expect(animation.currentTime).toBe(500);
	},
);

it('leaves unresolved animation times alone', () => {
	const { animation } = pulse({ currentTime: 2900 }, { currentTime: null });
	expect(animation.startTime).toBeNull();
	expect(animation.currentTime).toBeNull();
});

it.each([undefined, null, { currentTime: null }, { currentTime: '100' }, { currentTime: NaN }])(
	'uses the clock when the animation timeline is unavailable or invalid (%j)',
	(timeline) => {
		vi.spyOn(performance, 'now').mockReturnValue(2750);
		const { animation } = pulse(timeline);
		expect(animation.startTime).toBeNull();
		expect(animation.currentTime).toBe(350);
	},
);
