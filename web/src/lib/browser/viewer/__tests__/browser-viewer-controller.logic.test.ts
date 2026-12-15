import { afterEach, describe, expect, it, vi } from 'vitest';
import type { BrowserInputEvent, BrowserViewport } from '$shared/browser';
import type { ResizeResult, ViewerFrame } from '$lib/ws/browser-transport.svelte.js';
import type {
	BrowserFrameSink,
	BrowserViewerPort,
} from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import {
	BrowserViewerController,
	type BrowserPointerState,
	type DecodedBrowserFrame,
} from '../browser-viewer-controller.svelte.js';

const ref = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };
const box = { left: 0, top: 0, width: 800, height: 600 };

class FakeViewerPort implements BrowserViewerPort {
	streamConnected = true;
	sink: BrowserFrameSink | null = null;
	readonly acks: number[] = [];
	readonly inputs: BrowserInputEvent[] = [];
	readonly resizes: BrowserViewport[] = [];

	resized?: (result: ResizeResult | null) => boolean;
	refreshed?: (viewport: BrowserViewport) => void;
	readonly ids: string[] = [];
	attachViewer(
		_ref: typeof ref,
		sink: BrowserFrameSink,
		resized?: (result: ResizeResult | null) => boolean,
		refreshed?: (viewport: BrowserViewport) => void,
	): () => void {
		this.refreshed = refreshed;
		this.resized = resized;
		this.sink = sink;
		return () => (this.sink = null);
	}

	result(resizeId: string, ok = true, retryable = false) {
		return this.resized?.({
			...ref,
			type: 'browser-resize-result',
			resizeId,
			ok,
			retryable,
			code: ok ? null : 'failed',
			message: ok ? null : 'failed',
		});
	}

	sendInput(_ref: typeof ref, event: BrowserInputEvent): boolean {
		this.inputs.push(event);
		return true;
	}

	resize(_ref: typeof ref, viewport: BrowserViewport, id: string): boolean {
		this.ids.push(id);
		this.resizes.push(viewport);
		return true;
	}
}

function frame(seq: number, port: FakeViewerPort): ViewerFrame {
	return {
		watchId: 'watch',
		isCurrent: () => true,
		consume: () => port.acks.push(seq),
		type: 'browser-frame',
		executorId: 'local',
		runtimeId: 'runtime-1',
		tabId: 'tab-1',
		seq,
		jpeg: new Uint8Array([seq]),
		width: 1600,
		height: 1200,
		viewportWidth: 800,
		viewportHeight: 600,
	};
}

function pointer(overrides: Partial<BrowserPointerState> = {}): BrowserPointerState {
	return {
		pointerId: 1,
		pointerType: 'mouse',
		clientX: 400,
		clientY: 300,
		button: 0,
		buttons: 1,
		timeStamp: 0,
		altKey: false,
		ctrlKey: false,
		metaKey: false,
		shiftKey: false,
		...overrides,
	};
}

function setup(
	state: {
		inputEnabled?: boolean;
		resizeAllowed?: boolean;
		tabViewport?: BrowserViewport | null;
	} = {},
) {
	const port = new FakeViewerPort();
	const options = {
		inputEnabled: state.inputEnabled ?? true,
		resizeAllowed: state.resizeAllowed ?? true,
		tabViewport: state.tabViewport ?? { width: 1280, height: 800, deviceScaleFactor: 1 },
	};
	const decodes = new Map<string, (frame: DecodedBrowserFrame) => void>();
	const drawn: string[] = [];
	const closed: string[] = [];
	const animationFrames: (() => void)[] = [];
	const controller = new BrowserViewerController({
		port,
		ref,
		get inputEnabled() {
			return options.inputEnabled;
		},
		get resizeAllowed() {
			return options.resizeAllowed;
		},
		get tabViewport() {
			return options.tabViewport;
		},
		decodeFrame: (data) => new Promise((resolve) => decodes.set(`frame-${data[0]}`, resolve)),
		devicePixelRatio: () => 1,
		requestAnimationFrame: (callback) => {
			animationFrames.push(callback);
			return () => undefined;
		},
		resizeDelayMs: 10,
	});
	controller.attachRenderer({
		draw: (image) => drawn.push((image as DecodedBrowserFrame & { id: string }).id),
	});
	function finishDecode(data: string): void {
		decodes.get(data)?.({
			id: data,
			width: 1600,
			height: 1200,
			close: () => closed.push(data),
		} as DecodedBrowserFrame);
		decodes.delete(data);
	}
	return { port, options, controller, decodes, drawn, closed, finishDecode, animationFrames };
}

async function settle(): Promise<void> {
	for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
}

afterEach(() => {
	vi.useRealTimers();
});

describe('BrowserViewerController', () => {
	it('keeps a retained picture stale until a new frame paints', async () => {
		const { controller, port, finishDecode } = setup();
		const stop = controller.watch();
		port.sink?.(frame(1, port));
		finishDecode('frame-1');
		await settle();
		stop();
		controller.watch();
		port.sink?.(frame(2, port));
		expect(controller.hasFrame).toBe(true);
		expect(controller.stale).toBe(true);
		finishDecode('frame-2');
		await settle();
		expect(controller.stale).toBe(false);
	});

	it('continues after a rejected decode and clears the deadline', async () => {
		vi.useFakeTimers();
		const port = new FakeViewerPort();
		const decodeFrame = vi
			.fn()
			.mockRejectedValueOnce(new Error('Invalid JPEG'))
			.mockResolvedValueOnce({ width: 1, height: 1, close: vi.fn() });
		const controller = new BrowserViewerController({
			port,
			ref,
			decodeFrame,
			inputEnabled: false,
			resizeAllowed: false,
			tabViewport: null,
		});
		const draw = vi.fn();
		controller.attachRenderer({ draw });
		controller.watch();
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		try {
			port.sink?.(frame(1, port));
			await settle();
			expect(port.acks).toEqual([1]);
			expect(decodeFrame).toHaveBeenCalledOnce();
			port.sink?.(frame(2, port));
			await vi.advanceTimersByTimeAsync(0);
			expect(port.acks).toEqual([1, 2]);
			expect(draw).toHaveBeenCalledOnce();
			expect(vi.getTimerCount()).toBe(0);
		} finally {
			warning.mockRestore();
			controller.destroy();
		}
	});

	it('aborts a stalled decode on detach and destroy without painting late results', async () => {
		vi.useFakeTimers();
		const { controller, port, finishDecode, drawn, closed } = setup();
		const stop = controller.watch();
		port.sink?.(frame(1, port));
		stop();
		expect(port.acks).toEqual([1]);
		expect(vi.getTimerCount()).toBe(0);
		controller.watch();
		port.sink?.(frame(2, port));
		await settle();
		finishDecode('frame-2');
		await settle();
		expect(drawn).toEqual(['frame-2']);
		port.sink?.(frame(3, port));
		controller.destroy();
		await settle();
		expect(vi.getTimerCount()).toBe(0);
		expect(port.acks).toEqual([1, 2, 3]);
		finishDecode('frame-1');
		finishDecode('frame-3');
		await settle();
		expect(closed).toEqual(['frame-2', 'frame-1', 'frame-3']);
		expect(drawn).toEqual(['frame-2']);
	});

	it('retries a lone static frame once before releasing credit and closes the late bitmap', async () => {
		vi.useFakeTimers();
		const { controller, port, finishDecode, drawn, closed, decodes } = setup();
		controller.watch();
		port.sink?.(frame(1, port));
		const first = decodes.get('frame-1')!;
		await vi.advanceTimersByTimeAsync(5000);
		expect(port.acks).toEqual([]);
		expect(decodes.get('frame-1')).not.toBe(first);
		finishDecode('frame-1');
		await settle();
		expect(drawn).toEqual(['frame-1']);
		expect(port.acks).toEqual([1]);
		first({ width: 1, height: 1, close: () => closed.push('late') });
		await settle();
		expect(drawn).toEqual(['frame-1']);
		expect(closed).toEqual(['frame-1', 'late']);
		expect(vi.getTimerCount()).toBe(0);
	});

	it('suspends a blocked viewer after two attempts and marks the retained picture stale', async () => {
		vi.useFakeTimers();
		const { controller, port, finishDecode, drawn, closed } = setup();
		controller.watch();
		port.sink?.(frame(1, port));
		finishDecode('frame-1');
		await settle();
		port.sink?.(frame(2, port));
		await vi.advanceTimersByTimeAsync(5000);
		expect(controller.stale).toBe(true);
		expect(port.acks).toEqual([1]);
		await vi.advanceTimersByTimeAsync(5000);
		expect(port.acks).toEqual([1, 2]);
		expect(controller.decodePaused).toBe(true);
		controller.watch();
		expect(port.sink).toBeNull();
		expect(vi.getTimerCount()).toBe(0);
		finishDecode('frame-2');
		await settle();
		expect(controller.decodePaused).toBe(false);
		expect(drawn).toEqual(['frame-1']);
		expect(closed).toEqual(['frame-1', 'frame-2']);
	});

	it('releases a replaced retry immediately and closes the late result', async () => {
		vi.useFakeTimers();
		const { controller, port, finishDecode, drawn, closed } = setup();
		controller.watch();
		port.sink?.(frame(1, port));
		await vi.advanceTimersByTimeAsync(5000);
		port.sink?.(frame(2, port));
		await settle();
		expect(port.acks).toEqual([1, 2]);
		expect(vi.getTimerCount()).toBe(0);
		finishDecode('frame-1');
		await settle();
		expect(drawn).toEqual([]);
		expect(closed).toEqual(['frame-1']);
	});

	it('pauses at the replacement deadline when the old native decode still occupies a slot', async () => {
		vi.useFakeTimers();
		const { controller, port, finishDecode, drawn, closed, decodes } = setup();
		controller.watch();
		port.sink?.(frame(1, port));
		await vi.advanceTimersByTimeAsync(2000);
		port.sink?.(frame(2, port));
		expect(port.acks).toEqual([1]);
		expect(decodes.size).toBe(2);
		expect(vi.getTimerCount()).toBe(1);
		await vi.advanceTimersByTimeAsync(4999);
		expect(port.acks).toEqual([1]);
		await vi.advanceTimersByTimeAsync(1);
		expect(port.acks).toEqual([1, 2]);
		expect(port.sink).toBeNull();
		expect(controller.decodePaused).toBe(true);
		finishDecode('frame-1');
		await settle();
		controller.watch();
		port.sink?.(frame(3, port));
		finishDecode('frame-3');
		await settle();
		finishDecode('frame-2');
		await settle();
		expect(drawn).toEqual(['frame-3']);
		expect(closed).toEqual(['frame-1', 'frame-3', 'frame-2']);
		expect(port.acks).toEqual([1, 2, 3]);
		expect(vi.getTimerCount()).toBe(0);
	});

	it('paints the replacement immediately and closes the obsolete bitmap even if both report current', async () => {
		const { port, controller, decodes, drawn, closed, finishDecode } = setup();
		const stop = controller.watch();
		port.sink?.(frame(1, port));
		port.sink?.(frame(2, port));
		expect([...decodes.keys()]).toEqual(['frame-1', 'frame-2']);
		expect(port.acks).toEqual([1]);
		finishDecode('frame-2');
		await settle();
		expect(drawn).toEqual(['frame-2']);
		expect(port.acks).toEqual([1, 2]);
		finishDecode('frame-1');
		await settle();
		expect(drawn).toEqual(['frame-2']);
		expect(closed).toEqual(['frame-2', 'frame-1']);
		expect(port.acks).toEqual([1, 2]);
		expect(controller.hasFrame).toBe(true);
		expect(controller.page).toEqual({ width: 800, height: 600 });
		stop();
		expect(port.sink).toBeNull();
	});

	it('keeps a replacement current when the old socket resolves during its decode', async () => {
		vi.useFakeTimers();
		const { port, controller, finishDecode, drawn, closed } = setup();
		controller.watch();
		let current = true;
		port.sink?.({ ...frame(1, port), isCurrent: () => current });
		current = false;
		port.sink?.({ ...frame(2, port), watchId: 'replacement' });
		finishDecode('frame-1');
		await settle();
		expect(drawn).toEqual([]);
		expect(closed).toEqual(['frame-1']);
		expect(port.acks).toEqual([1]);
		expect(vi.getTimerCount()).toBe(1);
		finishDecode('frame-2');
		await settle();
		expect(drawn).toEqual(['frame-2']);
		expect(port.acks).toEqual([1, 2]);
		expect(vi.getTimerCount()).toBe(0);
	});

	it('discards a retired socket frame at its deadline without retrying or pausing', async () => {
		vi.useFakeTimers();
		const { port, controller, decodes, finishDecode, closed } = setup();
		controller.watch();
		let current = true;
		port.sink?.({ ...frame(1, port), isCurrent: () => current });
		const original = decodes.get('frame-1');
		current = false;
		await vi.advanceTimersByTimeAsync(5000);
		expect(decodes.get('frame-1')).toBe(original);
		expect(port.acks).toEqual([1]);
		expect(controller.decodePaused).toBe(false);
		expect(vi.getTimerCount()).toBe(0);
		finishDecode('frame-1');
		await settle();
		expect(closed).toEqual(['frame-1']);
	});

	it('maps pointer input to page coordinates and coalesces moves per animation frame', async () => {
		const { port, controller, finishDecode, animationFrames } = setup();
		controller.watch();
		port.sink?.(frame(1, port));
		finishDecode('frame-1');
		await settle();
		controller.pointerMove(pointer({ clientX: 100, clientY: 100, buttons: 0 }), box);
		controller.pointerMove(pointer({ clientX: 200, clientY: 150, buttons: 0 }), box);
		expect(port.inputs).toEqual([]);
		controller.pointerDown(pointer({ clientX: 400, clientY: 300 }), box);
		controller.pointerUp(pointer({ clientX: 400, clientY: 300, buttons: 0 }), box);
		expect(
			port.inputs.map((input) => (input.kind === 'mouse' ? [input.action, input.x, input.y] : [])),
		).toEqual([
			['move', 200, 150],
			['down', 400, 300],
			['up', 400, 300],
		]);
		animationFrames.splice(0).forEach((callback) => callback());
		expect(port.inputs).toHaveLength(3);
	});

	it('turns a touch drag into wheel scrolling and a tap into a click', async () => {
		const { port, controller, finishDecode } = setup();
		controller.watch();
		port.sink?.(frame(1, port));
		finishDecode('frame-1');
		await settle();
		const touch = { pointerType: 'touch', pointerId: 5 };
		const wide = { ...box, width: 1200 };
		controller.pointerDown(pointer({ ...touch, clientX: 10 }), wide);
		controller.pointerUp(pointer({ ...touch, clientX: 10, buttons: 0 }), wide);
		expect(port.inputs).toEqual([]);
		controller.pointerDown(pointer({ ...touch, clientY: 300 }), box);
		controller.pointerMove(pointer({ ...touch, clientY: 250 }), box);
		controller.pointerUp(pointer({ ...touch, clientY: 250, buttons: 0 }), box);
		expect(port.inputs).toEqual([
			{ kind: 'wheel', x: 400, y: 250, deltaX: 0, deltaY: 50, modifiers: 0 },
		]);
		port.inputs.length = 0;
		controller.pointerDown(pointer({ ...touch, clientX: 10, clientY: 20, timeStamp: 5_000 }), box);
		controller.pointerUp(
			pointer({ ...touch, clientX: 12, clientY: 21, buttons: 0, timeStamp: 5_050 }),
			box,
		);
		expect(
			port.inputs.map((input) => (input.kind === 'mouse' ? input.action : input.kind)),
		).toEqual(['move', 'down', 'up']);
	});

	it('forwards keys, releases them on blur, and sends committed text', async () => {
		const { port, controller } = setup();
		const keydown = {
			key: 'a',
			code: 'KeyA',
			repeat: false,
			altKey: false,
			ctrlKey: true,
			metaKey: false,
			shiftKey: false,
			defaultPrevented: false,
		};
		expect(controller.keyDown(keydown)).toBe(true);
		expect(controller.keyDown({ ...keydown, key: 'v', code: 'KeyV' })).toBe(false);
		expect(controller.keyDown({ ...keydown, key: 'k', code: 'KeyK', defaultPrevented: true })).toBe(
			false,
		);
		controller.releaseKeys();
		expect(controller.insertText('日本')).toBe(true);
		expect(port.inputs).toEqual([
			{ kind: 'key', action: 'down', key: 'a', code: 'KeyA', modifiers: 2, repeat: false },
			{ kind: 'key', action: 'up', key: 'a', code: 'KeyA', modifiers: 2, repeat: false },
			{ kind: 'text', text: '日本' },
		]);
		expect(controller.keyUp(keydown)).toBe(false);
	});

	it('sends no input while an agent holds the tab', async () => {
		const { port, options, controller, finishDecode } = setup({ inputEnabled: false });
		controller.watch();
		port.sink?.(frame(1, port));
		finishDecode('frame-1');
		await settle();
		controller.pointerDown(pointer(), box);
		expect(
			controller.keyDown({
				key: 'a',
				code: 'KeyA',
				repeat: false,
				altKey: false,
				ctrlKey: false,
				metaKey: false,
				shiftKey: false,
				defaultPrevented: false,
			}),
		).toBe(false);
		expect(controller.insertText('x')).toBe(false);
		expect(port.inputs).toEqual([]);
		options.inputEnabled = true;
		controller.pointerDown(pointer(), box);
		expect(port.inputs).toHaveLength(1);
	});

	it('retries a disconnected resize once on stream recovery', () => {
		vi.useFakeTimers();
		const { port, controller } = setup();
		controller.watch();
		const resize = vi.spyOn(port, 'resize').mockReturnValueOnce(false);
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		port.sink?.(frame(1, port));
		port.sink?.(frame(2, port));
		vi.advanceTimersByTime(250);
		expect(resize).toHaveBeenCalledTimes(2);
	});

	it('two confirmed viewers do not fight over later viewport broadcasts', () => {
		vi.useFakeTimers();
		const viewers = [setup(), setup()];
		for (const viewer of viewers) viewer.controller.watch();
		viewers.forEach(({ controller }, index) =>
			controller.observeSurfaceSize(800 + index * 100, 500),
		);
		vi.advanceTimersByTime(10);
		for (const { port } of viewers) expect(port.result(port.ids[0])).toBe(true);
		for (const { port } of viewers) {
			for (const viewer of viewers) {
				viewer.options.tabViewport = port.resizes[0];
				viewer.controller.syncViewport();
			}
		}
		vi.advanceTimersByTime(15000);
		for (const { port } of viewers) expect(port.resizes).toHaveLength(1);
	});

	it('refits once on regaining resize authority without chasing later viewport broadcasts', () => {
		vi.useFakeTimers();
		const { port, controller, options } = setup();
		const target = { width: 900, height: 500, deviceScaleFactor: 1 };
		controller.watch();
		controller.observeSurfaceSize(target.width, target.height);
		vi.advanceTimersByTime(10);
		expect(port.result(port.ids[0])).toBe(true);
		options.tabViewport = port.resizes[0];
		options.resizeAllowed = false;
		controller.syncViewport();
		options.tabViewport = { width: 800, height: 500, deviceScaleFactor: 1 };
		controller.syncViewport();
		expect(port.resizes).toHaveLength(1);

		options.resizeAllowed = true;
		controller.syncViewport();
		expect(port.resizes).toEqual([target, target]);
		expect(port.result(port.ids[1])).toBe(true);
		options.tabViewport = { width: 750, height: 500, deviceScaleFactor: 1 };
		controller.syncViewport();
		vi.advanceTimersByTime(15000);
		expect(port.resizes).toHaveLength(2);
	});

	it('does not resend a confirmed size on reconnect after another viewer resized', () => {
		vi.useFakeTimers();
		const { port, controller, options } = setup();
		controller.watch();
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		expect(port.result(port.ids[0])).toBe(true);
		options.tabViewport = { width: 800, height: 500, deviceScaleFactor: 1 };
		controller.syncViewport();
		port.streamConnected = false;
		controller.syncViewport();
		port.streamConnected = true;
		port.resized?.(null);
		controller.syncViewport();
		vi.advanceTimersByTime(15000);
		expect(port.resizes).toHaveLength(1);
	});

	it('retries accepted but unconfirmed resizes on reconnect, ignores stale results and coalesces sizes', () => {
		vi.useFakeTimers();
		const { port, controller } = setup();
		controller.watch();
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		port.streamConnected = false;
		controller.syncViewport();
		port.streamConnected = true;
		port.resized?.(null);
		expect(new Set(port.ids).size).toBe(2);
		port.result(port.ids[0]);
		controller.observeSurfaceSize(950, 500);
		vi.advanceTimersByTime(10);
		expect(port.ids).toHaveLength(2);
		port.result(port.ids[1], false, true);
		vi.advanceTimersByTime(250);
		expect(port.resizes[2].width).toBe(950);
		port.result(port.ids[2]);
		vi.advanceTimersByTime(15000);
		expect(port.ids).toHaveLength(3);
		expect(port.inputs).toEqual([]);
	});

	function reconnectAtOriginalSize() {
		vi.useFakeTimers();
		const { port, controller, options } = setup();
		const initial = options.tabViewport;
		controller.watch();
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		port.streamConnected = false;
		controller.observeSurfaceSize(initial.width, initial.height);
		vi.advanceTimersByTime(10);
		port.streamConnected = true;
		port.resized?.(null);
		expect(port.resizes[1]).toEqual(initial);
		return { port, controller, options, initial };
	}

	it('does not trust cached A after losing B and returning to A before inventory arrives', () => {
		const { port, controller, options, initial } = reconnectAtOriginalSize();
		expect(port.result(port.ids[0], false)).toBe(false);
		expect(port.result(port.ids[1])).toBe(true);
		options.tabViewport = port.resizes[0];
		port.refreshed?.(options.tabViewport);
		controller.syncViewport();
		expect(port.resizes[2]).toEqual(initial);
		expect(new Set(port.ids).size).toBe(3);
		controller.destroy();
	});

	it.each(['received', 'missing', 'offline measurement'])('ignores another viewer’s B through a second reconnect: %s', (scenario) => {
		const { port, controller, options, initial } = reconnectAtOriginalSize();
		expect(port.result(port.ids[1])).toBe(true);
		if (scenario === 'received') {
			options.tabViewport = { ...initial };
			port.refreshed?.(options.tabViewport);
			controller.syncViewport();
		}
		if (scenario !== 'offline measurement') options.tabViewport = { ...port.resizes[0] };
		controller.syncViewport();
		expect(port.resizes).toHaveLength(2);
		port.streamConnected = false;
		if (scenario === 'offline measurement') {
			controller.observeSurfaceSize(initial.width + 0.5, initial.height + 0.5);
			vi.advanceTimersByTime(10);
		}
		controller.syncViewport();
		port.streamConnected = true;
		port.resized?.(null);
		expect(port.resizes).toHaveLength(2);
		options.tabViewport = { ...port.resizes[0] };
		port.refreshed?.({ ...options.tabViewport });
		controller.syncViewport();
		vi.advanceTimersByTime(15000);
		expect(port.resizes).toHaveLength(2);
	});

	it('bounds timeout retries and stops after permanent failure', () => {
		vi.useFakeTimers();
		const { port, controller } = setup();
		controller.watch();
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(5260);
		expect(port.ids).toHaveLength(2);
		port.result(port.ids[1], false);
		vi.advanceTimersByTime(15000);
		expect(port.ids).toHaveLength(2);
	});

	it('disposes stale decoded frames without painting', async () => {
		const { port, controller, finishDecode, drawn, closed } = setup();
		controller.watch();
		let current = true;
		port.sink?.({ ...frame(1, port), isCurrent: () => current });
		current = false;
		finishDecode('frame-1');
		await settle();
		expect(drawn).toEqual([]);
		expect(closed).toEqual(['frame-1']);
	});

	it('resizes the tab to the surface once, only while a person may change it', () => {
		vi.useFakeTimers();
		const { port, options, controller } = setup({ resizeAllowed: false });
		controller.watch();
		controller.observeSurfaceSize(900.4, 500.9);
		vi.advanceTimersByTime(10);
		expect(port.resizes).toEqual([]);
		options.resizeAllowed = true;
		controller.syncViewport();
		controller.syncViewport();
		expect(port.resizes).toEqual([{ width: 900, height: 500, deviceScaleFactor: 1 }]);
		options.tabViewport = { width: 900, height: 500, deviceScaleFactor: 1 };
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		expect(port.resizes).toHaveLength(1);
	});
});
