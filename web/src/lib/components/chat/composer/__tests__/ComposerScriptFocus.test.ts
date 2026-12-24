import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '../../../shared/__tests__/resize-observer-harness';
import ComposerScriptFocusTestHost from './ComposerScriptFocusTestHost.svelte';

let originalMatchMedia: typeof window.matchMedia | undefined;

function installMatchMedia(): void {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		writable: true,
		value: vi.fn((query: string) => ({
			matches: false,
			media: query,
			onchange: null,
			addEventListener: vi.fn(),
			removeEventListener: vi.fn(),
			addListener: vi.fn(),
			removeListener: vi.fn(),
			dispatchEvent: vi.fn(),
		})),
	});
}

function clearBitsDismissableLayers(): void {
	(
		globalThis as typeof globalThis & {
			bitsDismissableLayers?: Map<unknown, unknown>;
		}
	).bitsDismissableLayers?.clear();
}

describe('Composer Script save focus', () => {
	let restoreObserver: () => void;
	beforeAll(() => {
		restoreObserver = installResizeObserverHarness();
	});
	afterAll(() => restoreObserver());
	beforeEach(() => {
		clearBitsDismissableLayers();
		originalMatchMedia = window.matchMedia;
		installMatchMedia();
	});
	afterEach(() => {
		cleanup();
		clearBitsDismissableLayers();
		vi.restoreAllMocks();
		document.body.innerHTML = '';
		if (originalMatchMedia) {
			Object.defineProperty(window, 'matchMedia', {
				configurable: true,
				writable: true,
				value: originalMatchMedia,
			});
		} else {
			Reflect.deleteProperty(window, 'matchMedia');
		}
	});

	it('returns focus to the trigger while the save is busy', async () => {
		const onChange = vi.fn();
		render(ComposerScriptFocusTestHost, { onChange });
		const trigger = screen.getByRole<HTMLButtonElement>('button', {
			name: 'Script permissions: Use executor settings',
		});
		trigger.focus();
		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByRole('button', { name: /^Off / }));

		await waitFor(() => expect(screen.queryByRole('button', { name: /^Off / })).toBeNull());
		expect(onChange).toHaveBeenCalledExactlyOnceWith({ mode: 'off' });
		expect(trigger.disabled).toBe(false);
		expect(trigger.getAttribute('aria-disabled')).toBe('true');
		expect(trigger.getAttribute('aria-busy')).toBe('true');
		await waitFor(() => expect(document.activeElement).toBe(trigger));
	});

	it('keeps an inline picker open through layout-only resize measurements', async () => {
		const { container } = render(ComposerScriptFocusTestHost, { onChange: vi.fn() });
		const trigger = screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		});
		await fireEvent.click(trigger);
		expect(await screen.findByRole('button', { name: /^Off / })).toBeTruthy();
		const toolbar = container.querySelector<HTMLElement>('[data-composer-toolbar]');
		expect(toolbar).not.toBeNull();
		ResizeObserverHarness.emit(toolbar!, 800);
		await tick();
		ResizeObserverHarness.emit(toolbar!, 780);
		await tick();
		expect(screen.getByRole('button', { name: /^Off / })).toBeTruthy();
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
	});

	it('closes a stale Custom draft when the policy revision changes', async () => {
		const onChange = vi.fn();
		const { component } = render(ComposerScriptFocusTestHost, { onChange });
		await fireEvent.click(screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		}));
		await fireEvent.click(await screen.findByRole('button', { name: /^Custom Choose each action/ }));
		expect(await screen.findByRole('dialog', { name: 'Custom Script permissions' })).toBeTruthy();

		component.updatePolicy({ mode: 'off' }, 'policy-2');

		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Script permissions: Off' })).toBeTruthy();
	});
});
