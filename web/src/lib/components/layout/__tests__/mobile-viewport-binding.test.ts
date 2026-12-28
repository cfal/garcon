import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { bindMobileViewport, bindViewportWidth } from '../mobile-viewport-binding';

function createViewport(
	overrides: Partial<{
		height: number;
		offsetTop: number;
		scale: number;
		width: number;
		offsetLeft: number;
	}> = {},
) {
	return Object.assign(new EventTarget(), {
		height: 800,
		offsetTop: 0,
		scale: 1,
		...overrides,
	}) satisfies Pick<
		VisualViewport,
		'height' | 'offsetTop' | 'scale' | 'addEventListener' | 'removeEventListener'
	> & { width?: number; offsetLeft?: number };
}

function useFakeSettleTimers(): void {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
	onTestFinished(() => {
		vi.useRealTimers();
	});
}

describe('bindMobileViewport', () => {
	let viewport = createViewport();
	let unbind: (() => void) | undefined;
	const onMetrics = vi.fn<Parameters<typeof bindMobileViewport>[0]>();
	const frames = new Map<number, FrameRequestCallback>();
	let nextFrameId = 0;
	const style = document.documentElement.style;

	function flushFrame() {
		const callbacks = [...frames.values()];
		frames.clear();
		for (const callback of callbacks) callback(0);
	}

	beforeEach(() => {
		viewport = createViewport();
		vi.stubGlobal('visualViewport', viewport);
		vi.stubGlobal('innerHeight', 800);
		vi.stubGlobal(
			'requestAnimationFrame',
			vi.fn<typeof requestAnimationFrame>((callback) => {
				const id = ++nextFrameId;
				frames.set(id, callback);
				return id;
			}),
		);
		vi.stubGlobal(
			'cancelAnimationFrame',
			vi.fn<typeof cancelAnimationFrame>((id) => {
				frames.delete(id);
			}),
		);
	});

	afterEach(() => {
		unbind?.();
		unbind = undefined;
		frames.clear();
		onMetrics.mockClear();
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	it('publishes native keyboard changes without overriding shell geometry', () => {
		const dispose = vi.fn();
		let update!: (height: number) => void;
		window.__GARCON_NATIVE__ = { version: 1, requestServerChooser() {}, keyboard: {
			setSteerShortcutActive() {},
			subscribeEnvironment(listener) {
				update = softwareHeight => listener({ hardwareConnected: false, softwareHeight });
				return dispose;
			},
		} };
		onTestFinished(() => { delete window.__GARCON_NATIVE__; });
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		update(320);
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(expect.objectContaining({
			keyboardVisible: true, keyboardHeight: 320, viewportOccluded: false,
		}));
		expect(style.getPropertyValue('--app-shell-height')).toBe('');
		unbind?.();
		unbind = undefined;
		expect(dispose).toHaveBeenCalledOnce();
	});

	it('coalesces initial and viewport events into one frame using the latest geometry', () => {
		unbind = bindMobileViewport(onMetrics);
		expect(onMetrics).not.toHaveBeenCalled();
		viewport.height = 500;
		viewport.offsetTop = 120;
		viewport.dispatchEvent(new Event('resize'));
		viewport.dispatchEvent(new Event('scroll'));
		window.dispatchEvent(new Event('resize'));
		expect(frames.size).toBe(1);
		flushFrame();

		expect(onMetrics).toHaveBeenCalledExactlyOnceWith({
			appHeight: 500,
			viewportOffsetTop: 120,
			viewportCenterY: 370,
			keyboardHeight: 300,
			keyboardVisible: true,
			viewportOccluded: true,
		});
		expect(style.getPropertyValue('--app-height')).toBe('500px');
		expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('120px');
		expect(style.getPropertyValue('--app-viewport-center-y')).toBe('370px');
	});

	it('falls back across transient tiny heights and clears overrides when occlusion ends', () => {
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		viewport.height = 500;
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({
				appHeight: 500,
				keyboardHeight: 300,
				keyboardVisible: true,
			}),
		);

		viewport.height = 1;
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(expect.objectContaining({ appHeight: 500 }));

		viewport.height = 800;
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({
				keyboardHeight: 0,
				keyboardVisible: false,
			}),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');
		expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
		expect(style.getPropertyValue('--app-viewport-center-y')).toBe('');
	});

	it('distinguishes a pinch-zoomed viewport from a keyboard overlay at the same scale', () => {
		vi.stubGlobal('innerHeight', 900);
		viewport.height = 600;
		viewport.offsetTop = 120;
		viewport.scale = 1.5;
		unbind = bindMobileViewport(onMetrics);
		flushFrame();

		expect(onMetrics).toHaveBeenLastCalledWith(expect.objectContaining({ keyboardHeight: 0 }));
		expect(style.getPropertyValue('--app-height')).toBe('');
		expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
		expect(style.getPropertyValue('--app-viewport-center-y')).toBe('');

		viewport.height = 390;
		viewport.offsetTop = 60;
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith({
			appHeight: 390,
			viewportOffsetTop: 60,
			viewportCenterY: 255,
			keyboardHeight: 210,
			keyboardVisible: true,
			viewportOccluded: true,
		});
		expect(style.getPropertyValue('--app-height')).toBe('390px');
		expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('60px');
		expect(style.getPropertyValue('--app-viewport-center-y')).toBe('255px');
	});

	it('does not treat a zoomed height below the app minimum as keyboard occlusion', () => {
		vi.stubGlobal('innerHeight', 600);
		viewport.height = 150;
		viewport.scale = 4;
		unbind = bindMobileViewport(onMetrics);
		flushFrame();

		expect(onMetrics).toHaveBeenLastCalledWith({
			appHeight: 600,
			viewportOffsetTop: 0,
			viewportCenterY: 300,
			keyboardHeight: 0,
			keyboardVisible: false,
			viewportOccluded: false,
		});
		expect(style.getPropertyValue('--app-height')).toBe('');
	});

	it('never misclassifies fold, staged delay, orientation, confinement, or dismissed-keyboard resume as a keyboard', ({
		onTestFinished,
	}) => {
		useFakeSettleTimers();
		const textarea = document.createElement('textarea');
		document.body.appendChild(textarea);
		onTestFinished(() => {
			textarea.blur();
			textarea.remove();
		});

		vi.stubGlobal('innerWidth', 669);
		vi.stubGlobal('innerHeight', 902);
		viewport = createViewport({ height: 902, width: 669, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 902, keyboardVisible: false }),
		);

		textarea.focus();
		vi.stubGlobal('innerWidth', 382);
		Object.assign(viewport, { width: 382 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		vi.advanceTimersByTime(400);

		vi.stubGlobal('innerHeight', 618);
		Object.assign(viewport, { height: 618 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({
				appHeight: 618,
				viewportOffsetTop: 0,
				keyboardHeight: 0,
				keyboardVisible: false,
			}),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');

		vi.stubGlobal('innerHeight', 500);
		Object.assign(viewport, { height: 500 });
		window.dispatchEvent(new Event('orientationchange'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 500, keyboardHeight: 0, keyboardVisible: false }),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');

		vi.stubGlobal('innerWidth', 466);
		vi.stubGlobal('innerHeight', 678);
		Object.assign(viewport, { width: 382, height: 678, offsetLeft: 0 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 678, keyboardHeight: 0, keyboardVisible: false }),
		);
		expect(style.getPropertyValue('--app-width')).toBe('382px');
		expect(style.getPropertyValue('--app-height')).toBe('');

		vi.stubGlobal('innerWidth', 382);
		vi.stubGlobal('innerHeight', 550);
		Object.assign(viewport, { width: 382, height: 550 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 550, keyboardHeight: 0, keyboardVisible: false }),
		);
		expect(style.getPropertyValue('--app-width')).toBe('');
		expect(style.getPropertyValue('--app-height')).toBe('');

		Object.assign(viewport, { height: 420, offsetTop: 100 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 420, keyboardHeight: 130, keyboardVisible: true }),
		);

		const visibilitySpy = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		document.dispatchEvent(new Event('visibilitychange'));
		vi.stubGlobal('innerHeight', 600);
		Object.assign(viewport, { height: 600, offsetTop: 0 });
		visibilitySpy.mockReturnValue('visible');
		document.dispatchEvent(new Event('visibilitychange'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 600, keyboardHeight: 0, keyboardVisible: false }),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');
	});

	it('refreshes on pageshow and visible-only visibility changes', () => {
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(frames.size).toBe(0);

		window.dispatchEvent(new Event('pageshow'));
		expect(frames.size).toBe(1);
		flushFrame();
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(frames.size).toBe(1);
		flushFrame();
		expect(onMetrics).toHaveBeenCalledTimes(3);
	});

	it('uses settle probes to recover from asynchronous resume frames without redundant unchanged emits', () => {
		useFakeSettleTimers();
		vi.stubGlobal('innerWidth', 382);
		vi.stubGlobal('innerHeight', 800);
		viewport = createViewport({ height: 800, width: 382, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		onMetrics.mockClear();

		window.dispatchEvent(new Event('pageshow'));
		flushFrame();
		expect(onMetrics).toHaveBeenCalledTimes(1);
		document.dispatchEvent(new FocusEvent('focusout'));
		vi.advanceTimersByTime(400);
		flushFrame();
		expect(onMetrics).toHaveBeenCalledTimes(1);

		vi.stubGlobal('innerHeight', 600);
		Object.assign(viewport, { height: 500, offsetTop: 100 });
		window.dispatchEvent(new Event('pageshow'));
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 500, keyboardHeight: 100, keyboardVisible: true }),
		);

		Object.assign(viewport, { height: 600, offsetTop: 0 });
		vi.advanceTimersByTime(150);
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 600, keyboardHeight: 0, keyboardVisible: false }),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');

		Object.assign(viewport, { height: 0, scale: 1 });
		window.dispatchEvent(new Event('pageshow'));
		flushFrame();
		Object.assign(viewport, { height: 600 });
		vi.advanceTimersByTime(150);
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 600, keyboardHeight: 0, keyboardVisible: false }),
		);

		Object.assign(viewport, { height: 500, scale: 1.2 });
		window.dispatchEvent(new Event('pageshow'));
		flushFrame();
		Object.assign(viewport, { height: 600, scale: 1, offsetTop: 0 });
		vi.advanceTimersByTime(150);
		flushFrame();
		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 600, keyboardHeight: 0, keyboardVisible: false }),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');
	});

	it('publishes horizontal confinement variables and shell transform for right and left rails', () => {
		vi.stubGlobal('innerWidth', 466);
		vi.stubGlobal('innerHeight', 678);
		viewport = createViewport({ height: 678, width: 382, offsetLeft: 0, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);
		unbind = bindMobileViewport(onMetrics);
		flushFrame();

		expect(style.getPropertyValue('--app-width')).toBe('382px');
		expect(style.getPropertyValue('--app-viewport-offset-left')).toBe('0px');
		expect(style.getPropertyValue('--app-viewport-inset-right')).toBe('84px');
		expect(style.getPropertyValue('--app-viewport-center-x')).toBe('191px');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('');

		Object.assign(viewport, { offsetLeft: 84 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(style.getPropertyValue('--app-width')).toBe('382px');
		expect(style.getPropertyValue('--app-viewport-offset-left')).toBe('84px');
		expect(style.getPropertyValue('--app-viewport-inset-right')).toBe('0px');
		expect(style.getPropertyValue('--app-viewport-center-x')).toBe('275px');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(84px, 0px, 0)');

		Object.assign(viewport, { scale: 1.5, width: 255 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(style.getPropertyValue('--app-width')).toBe('');
		expect(style.getPropertyValue('--app-viewport-inset-right')).toBe('');
		expect(style.getPropertyValue('--app-viewport-center-x')).toBe('');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('');

		Object.assign(viewport, { scale: 1, width: 466, offsetLeft: 0 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(style.getPropertyValue('--app-width')).toBe('');
	});

	it('clears vertical scroll drift across unconstrained and confined viewports while preserving confined scrollX', () => {
		const scrollTo = vi.fn();
		vi.stubGlobal('scrollTo', scrollTo);
		vi.stubGlobal('scrollX', 12);
		vi.stubGlobal('scrollY', 48);
		vi.stubGlobal('innerWidth', 382);
		vi.stubGlobal('innerHeight', 618);
		viewport = createViewport({ height: 618, width: 382, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);

		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		expect(scrollTo).toHaveBeenCalledExactlyOnceWith(0, 0);

		scrollTo.mockClear();
		vi.stubGlobal('scrollX', 0);
		vi.stubGlobal('scrollY', 48);
		vi.stubGlobal('innerWidth', 466);
		vi.stubGlobal('innerHeight', 678);
		Object.assign(viewport, { width: 382, height: 678, offsetLeft: 0, scale: 1 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(scrollTo).toHaveBeenCalledExactlyOnceWith(0, 0);

		scrollTo.mockClear();
		vi.stubGlobal('scrollX', 84);
		vi.stubGlobal('scrollY', 48);
		Object.assign(viewport, { offsetLeft: 84 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(scrollTo).toHaveBeenCalledExactlyOnceWith(84, 0);

		scrollTo.mockClear();
		vi.stubGlobal('scrollX', 84);
		vi.stubGlobal('scrollY', 0);
		viewport.dispatchEvent(new Event('scroll'));
		flushFrame();
		expect(scrollTo).not.toHaveBeenCalled();

		vi.stubGlobal('scrollY', 48);
		Object.assign(viewport, { height: 400 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(scrollTo).not.toHaveBeenCalled();

		Object.assign(viewport, { height: 452, width: 255, scale: 1.5 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();
		expect(scrollTo).not.toHaveBeenCalled();
	});

	it.each(['textarea', 'contenteditable'] as const)(
		'fits the shell to a focused %s accessory bar shift without tripping keyboardVisible or scrollTo',
		(controlKind) => {
			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
			onTestFinished(() => {
				vi.useRealTimers();
			});
			const scrollTo = vi.fn();
			vi.stubGlobal('scrollTo', scrollTo);
			vi.stubGlobal('scrollX', 0);
			vi.stubGlobal('scrollY', 55);
			vi.stubGlobal('innerWidth', 1024);
			vi.stubGlobal('innerHeight', 1024);
			viewport = createViewport({
				width: 1024,
				height: 1024,
				offsetTop: 0,
				scale: 1,
			});
			vi.stubGlobal('visualViewport', viewport);

			const control =
				controlKind === 'textarea'
					? document.createElement('textarea')
					: Object.assign(document.createElement('div'), { tabIndex: 0 });
			if (controlKind === 'contenteditable') {
				control.setAttribute('contenteditable', 'true');
			}
			document.body.appendChild(control);
			onTestFinished(() => {
				control.blur();
				control.remove();
			});

			unbind = bindMobileViewport(onMetrics);
			flushFrame();
			scrollTo.mockClear();

			control.focus();
			Object.assign(viewport, { height: 969, offsetTop: 55 });
			document.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
			flushFrame();

			expect(onMetrics).toHaveBeenLastCalledWith({
				appHeight: 969,
				viewportOffsetTop: 55,
				viewportCenterY: 540,
				keyboardHeight: 0,
				keyboardVisible: false,
				viewportOccluded: true,
			});
			expect(style.getPropertyValue('--app-height')).toBe('969px');
			expect(style.getPropertyValue('--app-shell-height')).toBe('969px');
			expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('55px');
			expect(style.getPropertyValue('--app-viewport-center-y')).toBe('540px');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
			expect(scrollTo).not.toHaveBeenCalled();

			control.blur();
			document.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
			flushFrame();
			expect(style.getPropertyValue('--app-height')).toBe('969px');
			expect(style.getPropertyValue('--app-shell-height')).toBe('969px');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
			expect(scrollTo).not.toHaveBeenCalled();

			Object.assign(viewport, { height: 1024, offsetTop: 0 });
			vi.advanceTimersByTime(150);
			flushFrame();

			expect(onMetrics).toHaveBeenLastCalledWith(
				expect.objectContaining({
					appHeight: 1024,
					viewportOffsetTop: 0,
					keyboardHeight: 0,
					keyboardVisible: false,
					viewportOccluded: false,
				}),
			);
			expect(style.getPropertyValue('--app-height')).toBe('');
			expect(style.getPropertyValue('--app-shell-height')).toBe('');
			expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('');
			expect(scrollTo).toHaveBeenCalledExactlyOnceWith(0, 0);
		},
	);

	it('holds viewport overrides during a pressed focus transfer to a button until pointer release settles', () => {
		useFakeSettleTimers();
		const scrollTo = vi.fn();
		vi.stubGlobal('scrollTo', scrollTo);
		vi.stubGlobal('scrollX', 0);
		vi.stubGlobal('scrollY', 55);
		vi.stubGlobal('innerWidth', 1024);
		vi.stubGlobal('innerHeight', 1024);
		viewport = createViewport({
			width: 1024,
			height: 969,
			offsetTop: 55,
			scale: 1,
		});
		vi.stubGlobal('visualViewport', viewport);

		const textarea = document.createElement('textarea');
		const button = document.createElement('button');
		document.body.append(textarea, button);
		onTestFinished(() => {
			textarea.remove();
			button.remove();
		});

		textarea.focus();
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		expect(style.getPropertyValue('--app-height')).toBe('969px');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
		scrollTo.mockClear();

		window.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 7 }));
		button.focus();
		document.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
		document.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
		flushFrame();
		vi.advanceTimersByTime(300);
		flushFrame();

		expect(style.getPropertyValue('--app-height')).toBe('969px');
		expect(style.getPropertyValue('--app-shell-height')).toBe('969px');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
		expect(scrollTo).not.toHaveBeenCalled();

		window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 7 }));
		flushFrame();
		expect(style.getPropertyValue('--app-height')).toBe('969px');

		Object.assign(viewport, { height: 1024, offsetTop: 0 });
		vi.advanceTimersByTime(150);
		flushFrame();

		expect(style.getPropertyValue('--app-height')).toBe('');
		expect(style.getPropertyValue('--app-shell-height')).toBe('');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('');
		expect(scrollTo).toHaveBeenCalledExactlyOnceWith(0, 0);
	});

	it.each(['pointerup', 'pointercancel', 'blur'] as const)(
		'holds accessory-bar fit across visualViewport frames during a held press until %s',
		(releaseKind) => {
			useFakeSettleTimers();
			const scrollTo = vi.fn();
			vi.stubGlobal('scrollTo', scrollTo);
			vi.stubGlobal('scrollX', 0);
			vi.stubGlobal('scrollY', 55);
			vi.stubGlobal('innerWidth', 1024);
			vi.stubGlobal('innerHeight', 1024);
			viewport = createViewport({ width: 1024, height: 969, offsetTop: 55, scale: 1 });
			vi.stubGlobal('visualViewport', viewport);

			const textarea = document.createElement('textarea');
			const button = document.createElement('button');
			document.body.append(textarea, button);
			onTestFinished(() => {
				textarea.remove();
				button.remove();
			});

			textarea.focus();
			unbind = bindMobileViewport(onMetrics);
			flushFrame();
			expect(style.getPropertyValue('--app-height')).toBe('969px');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
			onMetrics.mockClear();
			scrollTo.mockClear();

			viewport.dispatchEvent(new Event('scroll'));
			expect(frames.size).toBe(1);
			window.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 21 }));
			button.focus();
			document.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
			document.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
			flushFrame();

			expect(style.getPropertyValue('--app-height')).toBe('969px');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
			expect(onMetrics.mock.calls.every(([metrics]) => metrics.viewportOccluded)).toBe(true);

			Object.assign(viewport, { offsetTop: 48 });
			viewport.dispatchEvent(new Event('scroll'));
			viewport.dispatchEvent(new Event('resize'));
			flushFrame();
			vi.advanceTimersByTime(400);
			flushFrame();

			expect(style.getPropertyValue('--app-height')).toBe('969px');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(0px, 55px, 0)');
			expect(onMetrics.mock.calls.every(([metrics]) => metrics.viewportOccluded)).toBe(true);
			expect(scrollTo).not.toHaveBeenCalled();

			if (releaseKind === 'blur') {
				window.dispatchEvent(new Event('blur'));
			} else {
				window.dispatchEvent(new PointerEvent(releaseKind, { pointerId: 21 }));
			}
			flushFrame();

			expect(onMetrics).toHaveBeenLastCalledWith(
				expect.objectContaining({ viewportOccluded: false }),
			);
			expect(style.getPropertyValue('--app-height')).toBe('');
			expect(style.getPropertyValue('--app-shell-height')).toBe('');
			expect(style.getPropertyValue('--app-shell-transform')).toBe('');
			expect(scrollTo).toHaveBeenCalledExactlyOnceWith(0, 0);
		},
	);

	it('still applies window resizes and keyboard opening during a held pointer press', () => {
		useFakeSettleTimers();
		vi.stubGlobal('innerWidth', 1024);
		vi.stubGlobal('innerHeight', 1024);
		viewport = createViewport({ width: 1024, height: 969, offsetTop: 55, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);

		const textarea = document.createElement('textarea');
		const button = document.createElement('button');
		document.body.append(textarea, button);
		onTestFinished(() => {
			textarea.blur();
			textarea.remove();
			button.remove();
		});

		textarea.focus();
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		expect(style.getPropertyValue('--app-height')).toBe('969px');

		window.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 22 }));
		button.focus();
		vi.stubGlobal('innerHeight', 900);
		Object.assign(viewport, { height: 900, offsetTop: 0 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();

		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({ appHeight: 900, viewportOccluded: false }),
		);
		expect(style.getPropertyValue('--app-height')).toBe('');

		textarea.focus();
		Object.assign(viewport, { height: 500, offsetTop: 100 });
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();

		expect(onMetrics).toHaveBeenLastCalledWith(
			expect.objectContaining({
				appHeight: 500,
				keyboardVisible: true,
				viewportOccluded: true,
			}),
		);
		expect(style.getPropertyValue('--app-height')).toBe('500px');
	});

	it('publishes horizontal confinement while holding vertical fit during a press', () => {
		useFakeSettleTimers();
		vi.stubGlobal('scrollTo', vi.fn());
		vi.stubGlobal('innerWidth', 466);
		vi.stubGlobal('innerHeight', 678);
		viewport = createViewport({ width: 466, height: 623, offsetLeft: 0, offsetTop: 55, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);

		const textarea = document.createElement('textarea');
		const button = document.createElement('button');
		document.body.append(textarea, button);
		onTestFinished(() => {
			textarea.remove();
			button.remove();
		});

		textarea.focus();
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		expect(style.getPropertyValue('--app-height')).toBe('623px');

		window.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 31 }));
		button.focus();
		Object.assign(viewport, { width: 382, height: 678, offsetLeft: 84, offsetTop: 0, scale: 1 });
		viewport.dispatchEvent(new Event('scroll'));
		viewport.dispatchEvent(new Event('resize'));
		flushFrame();

		expect(style.getPropertyValue('--app-width')).toBe('382px');
		expect(style.getPropertyValue('--app-viewport-offset-left')).toBe('84px');
		expect(style.getPropertyValue('--app-height')).toBe('623px');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(84px, 55px, 0)');

		window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 31 }));
		flushFrame();

		expect(style.getPropertyValue('--app-height')).toBe('');
		expect(style.getPropertyValue('--app-shell-height')).toBe('');
		expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
		expect(style.getPropertyValue('--app-width')).toBe('382px');
		expect(style.getPropertyValue('--app-shell-transform')).toBe('translate3d(84px, 0px, 0)');
	});

	it('cancels pending work, removes listeners, and clears overrides on teardown', () => {
		viewport.height = 500;
		unbind = bindMobileViewport(onMetrics);
		flushFrame();
		viewport.dispatchEvent(new Event('resize'));
		expect(frames.size).toBe(1);
		unbind?.();
		unbind = undefined;
		expect(cancelAnimationFrame).toHaveBeenCalledOnce();
		expect(frames.size).toBe(0);
		expect(style.getPropertyValue('--app-height')).toBe('');
		expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
		expect(style.getPropertyValue('--app-viewport-center-y')).toBe('');

		viewport.dispatchEvent(new Event('resize'));
		viewport.dispatchEvent(new Event('scroll'));
		window.dispatchEvent(new Event('resize'));
		window.dispatchEvent(new Event('pageshow'));
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
		document.dispatchEvent(new Event('visibilitychange'));
		flushFrame();
		expect(onMetrics).toHaveBeenCalledOnce();
		expect(frames.size).toBe(0);
	});

	it('does nothing without visual viewport support or outside the browser', () => {
		vi.stubGlobal('visualViewport', undefined);
		unbind = bindMobileViewport(onMetrics);
		expect(unbind).toBeUndefined();
		expect(requestAnimationFrame).not.toHaveBeenCalled();
		expect(onMetrics).not.toHaveBeenCalled();

		vi.stubGlobal('window', undefined);
		unbind = bindMobileViewport(onMetrics);
		expect(unbind).toBeUndefined();
		expect(requestAnimationFrame).not.toHaveBeenCalled();
		expect(onMetrics).not.toHaveBeenCalled();
	});

	it('tracks effective viewport width across resize, orientationchange, pageshow, visibilitychange, visualViewport, and settle probes', ({
		onTestFinished,
	}) => {
		useFakeSettleTimers();
		vi.stubGlobal('innerWidth', 951);
		viewport = createViewport({ width: 951, height: 620, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);
		const onWidth = vi.fn<(width: number) => void>();
		const unbindWidth = bindViewportWidth(onWidth);
		onTestFinished(() => unbindWidth?.());

		Object.assign(viewport, { width: 382 });
		viewport.dispatchEvent(new Event('resize'));
		expect(onWidth).toHaveBeenLastCalledWith(382);

		vi.stubGlobal('innerWidth', 669);
		Object.assign(viewport, { width: 669 });
		window.dispatchEvent(new Event('orientationchange'));
		expect(onWidth).toHaveBeenLastCalledWith(669);

		vi.stubGlobal('innerWidth', 466);
		Object.assign(viewport, { width: 466 });
		window.dispatchEvent(new Event('pageshow'));
		expect(onWidth).toHaveBeenLastCalledWith(466);

		Object.assign(viewport, { width: 382 });
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(onWidth).toHaveBeenLastCalledWith(382);

		Object.assign(viewport, { width: 466 });
		vi.advanceTimersByTime(150);
		expect(onWidth).toHaveBeenLastCalledWith(466);

		const callCount = onWidth.mock.calls.length;
		unbindWidth?.();
		vi.stubGlobal('innerWidth', 951);
		Object.assign(viewport, { width: 951 });
		window.dispatchEvent(new Event('resize'));
		vi.advanceTimersByTime(400);
		expect(onWidth).toHaveBeenCalledTimes(callCount);
	});

	it('does not report transient tiny visual viewport widths through bindViewportWidth', () => {
		useFakeSettleTimers();
		vi.stubGlobal('innerWidth', 466);
		viewport = createViewport({ width: 382, height: 678, offsetLeft: 0, scale: 1 });
		vi.stubGlobal('visualViewport', viewport);
		const onWidth = vi.fn<(width: number) => void>();
		const unbindWidth = bindViewportWidth(onWidth);
		onTestFinished(() => unbindWidth?.());

		viewport.dispatchEvent(new Event('resize'));
		expect(onWidth).not.toHaveBeenCalled();

		Object.assign(viewport, { width: 120 });
		viewport.dispatchEvent(new Event('resize'));
		expect(onWidth).toHaveBeenLastCalledWith(466);
		expect(onWidth.mock.calls.flat()).not.toContain(120);

		Object.assign(viewport, { width: 466 });
		viewport.dispatchEvent(new Event('resize'));
		expect(onWidth).toHaveBeenCalledTimes(1);
	});
});
