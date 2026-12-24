import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import ImageViewer from '../ImageViewer.svelte';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';
import { FileSession } from '$lib/files/sessions/__tests__/file-session-fixture.js';
import { emulateDetachedScrollReset } from '../../../../test/detached-scroll.js';

describe('ImageViewer', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
	});

	function renderImage() {
		onTestFinished(installResizeObserverHarness());
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		session.imageObjectUrl = 'blob:image';
		render(ImageViewer, { session });
		const image = screen.getByRole('img');
		const viewport = image.closest('.overflow-auto') as HTMLDivElement;
		const canvas = viewport.firstElementChild as HTMLDivElement;
		const stage = image.parentElement as HTMLDivElement;
		Object.defineProperties(image, {
			naturalWidth: { value: 1400 },
			naturalHeight: { value: 900 },
		});
		Object.defineProperties(viewport, {
			clientWidth: { value: 601 },
			clientHeight: { value: 407 },
		});

		async function measureViewport(width: number, height: number) {
			ResizeObserverHarness.emit(viewport, width, height);
			await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
			await tick();
		}

		return { session, image, stage, canvas, measureViewport };
	}

	it('fits the canvas to the fractional viewport without rounding up into overflow', async () => {
		const { session, image, canvas, stage, measureViewport } = renderImage();
		await fireEvent.load(image);
		expect(stage.style.width).toBe('0px');
		await measureViewport(600.75, 406.75);

		expect(canvas.style.width).toBe('600.75px');
		expect(canvas.style.height).toBe('406.75px');
		expect(session.image.scale).toBeCloseTo((600.75 - 32) / 1400, 6);
	});

	it('keeps a loaded image visible when zoomed before the first measurement', async () => {
		const { session, image, stage, measureViewport } = renderImage();
		await fireEvent.load(image);
		await fireEvent.click(screen.getByRole('button', { name: /Zoom in/ }));
		await measureViewport(600.75, 406.75);

		expect(session.image.mode).toBe('manual');
		expect(stage.style.width).toBe('1750px');
	});

	it('honors Fit to window requested before the first measurement', async () => {
		const { session, image, measureViewport } = renderImage();
		await fireEvent.load(image);
		await fireEvent.click(screen.getByRole('button', { name: /Zoom in/ }));
		await fireEvent.click(screen.getByRole('button', { name: /Fit to window/ }));
		await measureViewport(600.75, 406.75);

		expect(session.image.mode).toBe('fit');
		expect(session.image.scale).toBeCloseTo((600.75 - 32) / 1400, 6);
	});

	it('remembers image dimensions when another view zooms the session while hidden', async () => {
		const { session, image, stage, measureViewport } = renderImage();
		await measureViewport(0, 0);
		await fireEvent.load(image);
		session.image.mode = 'manual';
		session.image.scale = 2;
		await measureViewport(600.75, 406.75);

		expect(stage.style.width).toBe('2800px');
	});

	it('preserves overflow at minimum zoom when the viewport is measured before load', async () => {
		const { session, image, canvas, measureViewport } = renderImage();
		await measureViewport(300, 200);
		await fireEvent.load(image);

		expect(session.image.scale).toBe(0.25);
		expect(canvas.style.width).toBe('382px');
		expect(canvas.style.height).toBe('257px');
	});

	it('keeps manual zoom state on the file session across presentation remounts', async () => {
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		const first = render(ImageViewer, { session });

		await fireEvent.click(screen.getByRole('button', { name: /Zoom in/ }));
		expect(session.image.mode).toBe('manual');
		expect(session.image.scale).toBe(1.25);
		expect(screen.getByText('125%')).toBeTruthy();

		first.unmount();
		render(ImageViewer, { session });
		expect(screen.getByText('125%')).toBeTruthy();
	});

	it('restores manual viewport offsets across presentation remounts', async () => {
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		session.imageObjectUrl = 'blob:image';
		session.image = {
			...session.image,
			mode: 'manual',
			scale: 2,
			scrollLeft: 31,
			scrollTop: 79,
		};
		const first = render(ImageViewer, { session });
		await tick();
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		const firstViewport = screen.getByRole('img').closest('.overflow-auto') as HTMLDivElement;
		expect(firstViewport.dataset.workspaceScrollRegion).toBe('primary');
		emulateDetachedScrollReset(firstViewport);
		expect(firstViewport.scrollLeft).toBe(31);
		expect(firstViewport.scrollTop).toBe(79);
		firstViewport.scrollLeft = 47;
		firstViewport.scrollTop = 113;
		await fireEvent.scroll(firstViewport);
		first.unmount();

		render(ImageViewer, { session });
		await tick();
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		const restoredViewport = screen.getByRole('img').closest('.overflow-auto') as HTMLDivElement;
		expect(restoredViewport.scrollLeft).toBe(47);
		expect(restoredViewport.scrollTop).toBe(113);
	});

	it('does not overwrite saved dialog offsets when unmounted before restoration', async () => {
		let nextFrame = 1;
		const frames = new Map<number, FrameRequestCallback>();
		vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
			const frame = nextFrame++;
			frames.set(frame, callback);
			return frame;
		});
		vi.stubGlobal('cancelAnimationFrame', (frame: number) => frames.delete(frame));
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		session.image = {
			...session.image,
			mode: 'manual',
			scrollLeft: 23,
			scrollTop: 101,
		};

		const dialog = render(ImageViewer, { session });
		await tick();
		dialog.unmount();

		expect(session.image.scrollLeft).toBe(23);
		expect(session.image.scrollTop).toBe(101);
	});

	it('does not overwrite saved offsets before the initial restore frame', async () => {
		let nextFrame = 1;
		const frames = new Map<number, FrameRequestCallback>();
		vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
			const frame = nextFrame++;
			frames.set(frame, callback);
			return frame;
		});
		vi.stubGlobal('cancelAnimationFrame', (frame: number) => frames.delete(frame));
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		session.imageObjectUrl = 'blob:image';
		session.image = {
			...session.image,
			mode: 'manual',
			scrollLeft: 23,
			scrollTop: 101,
		};
		render(ImageViewer, { session });
		await tick();
		const viewport = screen.getByRole('img').closest('.overflow-auto') as HTMLDivElement;

		viewport.scrollLeft = 0;
		viewport.scrollTop = 0;
		await fireEvent.scroll(viewport);

		expect(session.image.scrollLeft).toBe(23);
		expect(session.image.scrollTop).toBe(101);
	});

	it('keeps the initial cursor focal point stable through a rapid wheel burst', async () => {
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		session.imageObjectUrl = 'blob:image';
		session.image = { ...session.image, mode: 'manual' };
		render(ImageViewer, { session });
		await tick();
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));

		let nextFrame = 1;
		const frames = new Map<number, FrameRequestCallback>();
		vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
			const frame = nextFrame++;
			frames.set(frame, callback);
			return frame;
		});
		vi.stubGlobal('cancelAnimationFrame', (frame: number) => frames.delete(frame));
		const flushFrame = () => {
			const callbacks = [...frames.values()];
			frames.clear();
			for (const callback of callbacks) callback(performance.now());
		};

		const image = screen.getByRole('img');
		const viewport = image.closest('.overflow-auto') as HTMLDivElement;
		viewport.getBoundingClientRect = () => new DOMRect(0, 0, 500, 400);
		image.getBoundingClientRect = () => new DOMRect(100, 100, 200, 100);
		viewport.scrollLeft = 0;
		viewport.scrollTop = 0;

		for (let eventIndex = 0; eventIndex < 2; eventIndex += 1) {
			const wheelEvent = new Event('wheel', { bubbles: true, cancelable: true });
			Object.defineProperties(wheelEvent, {
				ctrlKey: { value: true },
				metaKey: { value: false },
				deltaY: { value: -100 },
				clientX: { value: 150 },
				clientY: { value: 125 },
			});
			await fireEvent(viewport, wheelEvent);
		}

		expect(session.image.scale).toBeCloseTo(Math.exp(0.4));

		image.getBoundingClientRect = () => new DOMRect(80, 80, 400, 200);
		flushFrame();
		expect(viewport.scrollLeft).toBe(30);
		expect(viewport.scrollTop).toBe(5);
		expect(session.image.scrollLeft).toBe(30);
		expect(session.image.scrollTop).toBe(5);
	});

	it('keeps rendered geometry stable while persisting user scroll', async () => {
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'image.png',
			},
			'/workspace/project\0image.png',
		);
		session.imageObjectUrl = 'blob:image';
		session.image = { ...session.image, mode: 'manual', scale: 2 };
		render(ImageViewer, { session });
		await tick();
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));

		const image = screen.getByRole('img');
		const viewport = image.closest('.overflow-auto') as HTMLDivElement;
		const stage = image.parentElement as HTMLDivElement;
		const canvas = stage.parentElement as HTMLDivElement;
		viewport.getBoundingClientRect = () => new DOMRect(0, 0, 500, 400);
		image.getBoundingClientRect = () => new DOMRect(80, 80, 400, 200);
		const renderedGeometry = {
			canvas: canvas.getAttribute('style'),
			stage: stage.getAttribute('style'),
		};

		viewport.scrollLeft = 47;
		viewport.scrollTop = 113;
		await fireEvent.scroll(viewport);
		await tick();

		expect(session.image.scrollLeft).toBe(47);
		expect(session.image.scrollTop).toBe(113);
		expect(Object.keys(session.image).sort()).toEqual(['mode', 'scale', 'scrollLeft', 'scrollTop']);
		expect({
			canvas: canvas.getAttribute('style'),
			stage: stage.getAttribute('style'),
		}).toEqual(renderedGeometry);
	});
});
