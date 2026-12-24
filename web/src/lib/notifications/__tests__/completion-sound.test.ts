import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import {
	installCompletionSoundUnlockListeners,
	MAX_CUSTOM_COMPLETION_SOUND_BYTES,
	shouldPlayCompletionSound,
	validateCustomCompletionSound,
} from '../completion-sound';

function file(name: string, type: string, size: number): Pick<File, 'name' | 'size' | 'type'> {
	return { name, type, size };
}

describe('completion sound', () => {
	it('accepts supported audio types and extensions', () => {
		expect(validateCustomCompletionSound(file('done.mp3', 'audio/mpeg', 100))).toBeNull();
		expect(validateCustomCompletionSound(file('done.wav', '', 100))).toBeNull();
		expect(validateCustomCompletionSound(file('DONE.OGG', '', 100))).toBeNull();
	});

	it('rejects empty, oversized, and unsupported files', () => {
		expect(validateCustomCompletionSound(file('done.mp3', 'audio/mpeg', 0))).toBe('empty');
		expect(
			validateCustomCompletionSound(
				file('done.mp3', 'audio/mpeg', MAX_CUSTOM_COMPLETION_SOUND_BYTES + 1),
			),
		).toBe('too-large');
		expect(validateCustomCompletionSound(file('done.txt', 'text/plain', 100))).toBe(
			'unsupported-type',
		);
		expect(validateCustomCompletionSound(file('done.mp3', 'text/plain', 100))).toBe(
			'unsupported-type',
		);
	});

	it('honors disabled and focus-aware playback preferences', () => {
		expect(
			shouldPlayCompletionSound({ mode: 'off', volume: 1, visibility: 'always' }, 'hidden', false),
		).toBe(false);
		expect(
			shouldPlayCompletionSound(
				{ mode: 'default', volume: 1, visibility: 'unfocused' },
				'visible',
				true,
			),
		).toBe(false);
		expect(
			shouldPlayCompletionSound(
				{ mode: 'default', volume: 1, visibility: 'unfocused' },
				'visible',
				false,
			),
		).toBe(true);
		expect(
			shouldPlayCompletionSound(
				{ mode: 'default', volume: 1, visibility: 'unfocused' },
				'hidden',
				true,
			),
		).toBe(true);
		expect(
			shouldPlayCompletionSound(
				{ mode: 'default', volume: 1, visibility: 'always' },
				'visible',
				true,
				true,
			),
		).toBe(true);
	});

	it('allows test playback to override the disabled mode', () => {
		expect(
			shouldPlayCompletionSound(
				{ mode: 'off', volume: 1, visibility: 'unfocused' },
				'visible',
				true,
				true,
			),
		).toBe(true);
	});

	it('does not initialize Web Audio until completion sounds are enabled', async () => {
		const originalAudioContext = window.AudioContext;
		const audioContextConstructor = vi.fn(
			class AudioContextMock {
				state = 'running';
			},
		);
		Object.defineProperty(window, 'AudioContext', {
			configurable: true,
			value: audioContextConstructor,
		});
		let enabled = false;
		const isEnabled = vi.fn(() => enabled);
		const removeListeners = installCompletionSoundUnlockListeners(isEnabled);
		const target = document.createElement('button');
		target.addEventListener('pointerdown', (event) => event.stopPropagation());
		document.body.append(target);

		try {
			target.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
			expect(audioContextConstructor).not.toHaveBeenCalled();

			enabled = true;
			target.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
			expect(audioContextConstructor).toHaveBeenCalledOnce();
			await Promise.resolve();
			expect(isEnabled).toHaveBeenCalledTimes(2);
			target.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
			await Promise.resolve();
			expect(isEnabled).toHaveBeenCalledTimes(2);
		} finally {
			removeListeners();
			target.remove();
			Object.defineProperty(window, 'AudioContext', {
				configurable: true,
				value: originalAudioContext,
			});
		}
	});
});

async function audioFixture() {
	vi.resetModules();
	const sound = await import('../completion-sound');
	const start = vi.fn();
	const context = {
		state: 'suspended' as AudioContextState,
		resume: vi.fn(async () => {
			context.state = 'running';
		}),
	} satisfies Pick<AudioContext, 'state' | 'resume'>;
	const parameter = {
		setValueAtTime: vi.fn(),
		exponentialRampToValueAtTime: vi.fn(),
	} satisfies Pick<AudioParam, 'setValueAtTime' | 'exponentialRampToValueAtTime'>;
	const constructor = vi.fn(
		class {
			constructor() {
				return Object.assign(context, {
					createGain: () => ({ gain: parameter, connect: vi.fn() }),
					createOscillator: () => ({
						frequency: parameter,
						connect: vi.fn(),
						start,
						stop: vi.fn(),
					}),
				});
			}
		},
	);
	vi.stubGlobal('AudioContext', constructor);
	const install = () => sound.installCompletionSoundUnlockListeners(() => true);
	return { sound, context, start, install };
}

describe('completion sound unlock', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
	});

	it.each(['pointerdown', 'keydown'])(
		'keeps listening after a blocked %s',
		async (first) => {
			const f = await audioFixture();
			f.context.resume.mockReturnValueOnce(new Promise<void>(() => {}));
			onTestFinished(f.install());
			if (first === 'keydown')
				document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift' }));
			else window.dispatchEvent(new PointerEvent('pointerdown', { pointerType: 'touch' }));
			window.dispatchEvent(new PointerEvent(first === 'keydown' ? 'pointerdown' : 'pointerup'));
			expect(f.context.resume).toHaveBeenCalledTimes(2);
			expect(f.context.state).toBe('running');
		},
	);

	it('resumes without a click on the first turn and after suspension', async ({
		onTestFinished,
	}) => {
		const f = await audioFixture();
		onTestFinished(f.install());
		expect(f.context.resume).not.toHaveBeenCalled();
		expect(await f.sound.unlockCompletionSound()).toBe(true);
		expect(f.sound.isCompletionSoundRunning()).toBe(true);
		f.context.state = 'suspended';
		expect(f.sound.isCompletionSoundRunning()).toBe(false);
		expect(await f.sound.unlockCompletionSound()).toBe(true);
		await f.sound.playCompletionSound({ mode: 'default', volume: 1, visibility: 'always' });
		expect(f.context.resume).toHaveBeenCalledTimes(2);
		expect(f.start).toHaveBeenCalled();
	});

	it('bounds a pending resume and retries after refusal', async () => {
		const f = await audioFixture();
		vi.useFakeTimers();
		onTestFinished(() => {
			vi.useRealTimers();
		});
		f.context.resume
			.mockReturnValueOnce(new Promise<void>(() => {}))
			.mockRejectedValueOnce(new Error('blocked'));
		const pending = f.sound.unlockCompletionSound();
		await vi.advanceTimersByTimeAsync(500);
		expect(await pending).toBe(false);
		expect(await f.sound.unlockCompletionSound()).toBe(false);
		expect(await f.sound.unlockCompletionSound()).toBe(true);
	});
});
