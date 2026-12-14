import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '../../shared/__tests__/resize-observer-harness.js';
import FileTreeBreadcrumbs from '../FileTreeBreadcrumbs.svelte';

function animationFrame(): Promise<void> {
	return new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
}

const breadcrumbs = [
	{ name: 'workspace', path: '/workspace' },
	{ name: 'team', path: '/workspace/team' },
	{ name: 'project', path: '/workspace/team/project' },
	{ name: 'src', path: '/workspace/team/project/src' },
];

describe('FileTreeBreadcrumbs', () => {
	let restoreResizeObserver: () => void;

	beforeEach(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});

	afterEach(() => {
		cleanup();
		restoreResizeObserver();
	});

	it('displays the absolute base and reveals the full current path without navigating', async () => {
		const onNavigate = vi.fn();
		render(FileTreeBreadcrumbs, { breadcrumbs, onNavigate });
		expect(screen.getByRole('button', { name: '/workspace' }).textContent?.trim()).toBe(
			'/workspace',
		);
		await fireEvent.click(screen.getByRole('button', { name: '/workspace/team/project/src' }));
		const input = screen.getByRole('textbox', { name: 'File location' }) as HTMLInputElement;
		expect(input.value).toBe('/workspace/team/project/src');
		expect(input.readOnly).toBe(true);
		expect(onNavigate).not.toHaveBeenCalled();
	});

	it('measures resizes in the next animation frame and moves middle segments into one overflow menu', async () => {
		const onNavigate = vi.fn();
		const { container } = render(FileTreeBreadcrumbs, { breadcrumbs, onNavigate });
		await tick();
		const root = container.querySelector<HTMLElement>('[data-file-tree-breadcrumbs] > div');
		if (!root) throw new Error('Expected breadcrumb layout root');
		let availableWidth = 400;
		let rootReads = 0;
		let segmentReads = 0;
		Object.defineProperty(root, 'clientWidth', {
			get: () => {
				rootReads += 1;
				return availableWidth;
			},
		});
		const measuredWidth = (width: number) => () => {
			segmentReads += 1;
			return { width } as DOMRect;
		};
		for (const element of container.querySelectorAll<HTMLElement>('[data-breadcrumb-measure]')) {
			element.getBoundingClientRect = measuredWidth(60);
		}
		const separator = container.querySelector<HTMLElement>('[data-breadcrumb-separator-measure]');
		const overflow = container.querySelector<HTMLElement>('[data-breadcrumb-overflow-measure]');
		if (!separator || !overflow) throw new Error('Expected breadcrumb measurement controls');
		separator.getBoundingClientRect = measuredWidth(12);
		overflow.getBoundingClientRect = measuredWidth(24);

		ResizeObserverHarness.emit(root, availableWidth);
		expect(rootReads + segmentReads).toBe(0);
		await animationFrame();
		await tick();
		expect(rootReads).toBe(1);
		expect(segmentReads).toBeGreaterThan(0);
		expect(screen.getByRole('button', { name: '/workspace/team' })).toBeTruthy();

		const segmentReadsPerMeasurement = segmentReads;
		availableWidth = 190;
		ResizeObserverHarness.emit(root, availableWidth);
		ResizeObserverHarness.emit(root, availableWidth);
		expect(rootReads).toBe(1);
		expect(segmentReads).toBe(segmentReadsPerMeasurement);
		expect(screen.getByRole('button', { name: '/workspace/team' })).toBeTruthy();
		await animationFrame();
		await tick();
		expect(rootReads).toBe(2);
		expect(segmentReads).toBe(2 * segmentReadsPerMeasurement);
		expect(screen.queryByRole('button', { name: '/workspace/team' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'File location' }));
		expect(screen.getByRole('menuitem', { name: '/workspace/team' })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: '/workspace/team/project' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('menuitem', { name: '/workspace/team' }));
		expect(onNavigate).toHaveBeenCalledWith(1);
	});

	it('disconnects its measurement observer and cancels a pending measurement on destroy', async () => {
		const rendered = render(FileTreeBreadcrumbs, {
			breadcrumbs,
			onNavigate: vi.fn(),
		});
		await tick();
		expect(ResizeObserverHarness.instances.some((observer) => observer.observed.size > 0)).toBe(
			true,
		);

		const root = rendered.container.querySelector<HTMLElement>('[data-file-tree-breadcrumbs] > div');
		if (!root) throw new Error('Expected breadcrumb layout root');
		const frame = 123;
		const request = vi.spyOn(globalThis, 'requestAnimationFrame').mockReturnValue(frame);
		const cancel = vi.spyOn(globalThis, 'cancelAnimationFrame');
		try {
			ResizeObserverHarness.emit(root, 400);
			expect(request).toHaveBeenCalledOnce();

			rendered.unmount();
			expect(cancel).toHaveBeenCalledWith(frame);
			expect(
				ResizeObserverHarness.instances.every((observer) => observer.observed.size === 0),
			).toBe(true);
		} finally {
			request.mockRestore();
			cancel.mockRestore();
		}
	});
});
