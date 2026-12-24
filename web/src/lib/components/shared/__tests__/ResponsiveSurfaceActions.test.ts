import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { installResizeObserverHarness, ResizeObserverHarness } from './resize-observer-harness.js';
import ResponsiveSurfaceActionsTestHost from './ResponsiveSurfaceActionsTestHost.svelte';
import ResponsiveSurfaceActions from '../ResponsiveSurfaceActions.svelte';
import Save from '@lucide/svelte/icons/save';

function animationFrame(): Promise<void> {
	return new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
}

describe('ResponsiveSurfaceActions', () => {
	let restoreResizeObserver: () => void;

	beforeEach(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});

	afterEach(() => {
		cleanup();
		restoreResizeObserver();
	});

	it.each([true, false])(
		'keeps shared primary roles and compact padding (label: %s)',
		(showLabel) => {
			render(ResponsiveSurfaceActions, {
				menuLabel: 'File actions',
				actions: [
					{
						id: 'save',
						label: 'Save',
						icon: Save,
						onclick: () => {},
						variant: 'primary',
						showLabel,
					},
				],
			});
			const button = screen.getByRole('button', { name: 'Save' });
			for (const className of [
				'bg-primary',
				'text-primary-foreground',
				'rounded-(--control-radius)',
				'focus-visible:ring-ring',
			]) {
				expect(button.classList).toContain(className);
			}
			expect(button.classList).not.toContain('bg-interactive-accent');
			expect(button.classList).not.toContain('has-[>svg]:px-2.5');
			expect(button.classList).toContain(showLabel ? 'has-[>svg]:px-2' : 'has-[>svg]:px-0');
			expect(button.classList).toContain(showLabel ? 'px-2' : 'px-0');
		},
	);

	it('observes new measurement controls but does not remeasure state-only changes', async () => {
		const save = { id: 'save', label: 'Save', icon: Save, onclick: () => {} };
		const view = render(ResponsiveSurfaceActions, { menuLabel: 'File actions', actions: [save] });
		const measure = view.container.querySelector<HTMLElement>(
			'[data-surface-action-measure="save"]',
		);
		if (!measure) throw new Error('Expected save measurement control');
		const read = vi.spyOn(measure, 'getBoundingClientRect');
		await Promise.resolve();
		read.mockClear();
		await view.rerender({ actions: [{ ...save, busy: true, disabled: true, title: 'Saving' }] });
		expect(read).not.toHaveBeenCalled();
		await view.rerender({ actions: [save, { ...save, id: 'other' }] });
		const added = view.container.querySelector('[data-surface-action-measure="other"]');
		if (!added) throw new Error('Expected new measurement control');
		expect(ResizeObserverHarness.instances.some((observer) => observer.observed.has(added))).toBe(
			true,
		);
	});

	it('measures resizes in the next animation frame and moves lower-priority actions into one persistent menu', async () => {
		const { container } = render(ResponsiveSurfaceActionsTestHost);
		await Promise.resolve();
		const root = container.querySelector<HTMLElement>('[data-responsive-surface-actions]');
		if (!root) throw new Error('Expected responsive action root');
		let availableWidth = 270;
		let rootReads = 0;
		let controlReads = 0;
		Object.defineProperty(root, 'clientWidth', {
			get: () => {
				rootReads += 1;
				return availableWidth;
			},
		});
		const measuredWidth = (width: number) => () => {
			controlReads += 1;
			return { width } as DOMRect;
		};
		for (const element of container.querySelectorAll<HTMLElement>(
			'[data-surface-action-measure]',
		)) {
			const width =
				element.dataset.surfaceActionMeasure === 'filter'
					? 80
					: element.dataset.surfaceActionMeasure === 'project'
						? 100
						: 32;
			element.getBoundingClientRect = measuredWidth(width);
		}
		const menuMeasure = container.querySelector<HTMLElement>(
			'[data-surface-action-overflow-measure]',
		);
		if (!menuMeasure) throw new Error('Expected menu measurement control');
		menuMeasure.getBoundingClientRect = measuredWidth(32);

		ResizeObserverHarness.emit(root, availableWidth);
		expect(rootReads + controlReads).toBe(0);
		await animationFrame();
		await tick();
		expect(rootReads).toBe(1);
		expect(controlReads).toBeGreaterThan(0);
		expect(screen.getByRole('button', { name: 'Filter files' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Go to chat project' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Refresh files' })).toBeTruthy();
		expect(screen.getAllByRole('button', { name: 'File browser actions' })).toHaveLength(1);

		const controlReadsBeforeResize = controlReads;
		availableWidth = 240;
		ResizeObserverHarness.emit(root, availableWidth);
		ResizeObserverHarness.emit(menuMeasure, 32);
		expect(rootReads).toBe(1);
		expect(controlReads).toBe(controlReadsBeforeResize);
		expect(screen.getByRole('button', { name: 'Refresh files' })).toBeTruthy();
		await animationFrame();
		await tick();
		expect(rootReads).toBe(2);
		expect(screen.getByRole('button', { name: 'Filter files' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Go to chat project' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Refresh files' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'File browser actions' }));
		expect(document.querySelector('[data-overflow-action="refresh"]')).toBeTruthy();
		expect(screen.getByText('Preferences')).toBeTruthy();
	});

	it('places leading menu content before a separator and overflow actions', async () => {
		const { container } = render(ResponsiveSurfaceActionsTestHost, {
			props: { leadingContent: true },
		});
		await Promise.resolve();
		const root = container.querySelector<HTMLElement>('[data-responsive-surface-actions]');
		if (!root) throw new Error('Expected responsive action root');
		Object.defineProperty(root, 'clientWidth', { get: () => 240 });
		for (const element of container.querySelectorAll<HTMLElement>(
			'[data-surface-action-measure]',
		)) {
			const width =
				element.dataset.surfaceActionMeasure === 'filter'
					? 80
					: element.dataset.surfaceActionMeasure === 'project'
						? 100
						: 32;
			element.getBoundingClientRect = () => ({ width }) as DOMRect;
		}
		const menuMeasure = container.querySelector<HTMLElement>(
			'[data-surface-action-overflow-measure]',
		);
		if (!menuMeasure) throw new Error('Expected menu measurement control');
		menuMeasure.getBoundingClientRect = () => ({ width: 32 }) as DOMRect;

		ResizeObserverHarness.emit(root, 240);
		await animationFrame();
		await tick();
		expect(screen.getAllByRole('button', { name: 'File browser actions' })).toHaveLength(1);
		expect(screen.queryByRole('button', { name: 'Refresh files' })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'File browser actions' }));
		const leading = document.querySelector<HTMLElement>('[data-leading-menu-content]');
		const separator = document.querySelector<HTMLElement>('[data-slot="dropdown-menu-separator"]');
		const overflowAction = screen.getByRole('menuitem', { name: 'Refresh files' });
		if (!leading || !separator) throw new Error('Expected ordered menu content');
		expect(leading.compareDocumentPosition(separator) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(
			0,
		);
		expect(
			separator.compareDocumentPosition(overflowAction) & Node.DOCUMENT_POSITION_FOLLOWING,
		).not.toBe(0);
	});

	it('disconnects every observer and cancels a pending measurement on destroy', async () => {
		const rendered = render(ResponsiveSurfaceActionsTestHost);
		await Promise.resolve();
		expect(ResizeObserverHarness.instances.some((observer) => observer.observed.size > 0)).toBe(
			true,
		);
		const root = rendered.container.querySelector<HTMLElement>(
			'[data-responsive-surface-actions]',
		);
		if (!root) throw new Error('Expected responsive action root');
		const frame = 123;
		const request = vi.spyOn(globalThis, 'requestAnimationFrame').mockReturnValue(frame);
		const cancel = vi.spyOn(globalThis, 'cancelAnimationFrame');
		try {
			ResizeObserverHarness.emit(root, 240);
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
