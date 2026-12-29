import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { buildPermissionOptions, buildThinkingOptions } from '$lib/chat/composer/composer-controls';
import { scriptPolicyFixture } from '../../../../../test/script-policy';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '../../../shared/__tests__/resize-observer-harness';
import ComposerScriptFocusTestHost from './ComposerScriptFocusTestHost.svelte';
import ComposerBottomBar from '../ComposerBottomBar.svelte';
import type { ComposerScriptPermissionSelection } from '../composer-toolbar-types';

async function openFoldedPicker(overrides: Partial<ComposerScriptPermissionSelection> = {}) {
	const settings: ComposerScriptPermissionSelection = {
		value: 'executor',
		resetKey: 'policy-1',
		ceiling: scriptPolicyFixture('allow'),
		onChange: vi.fn(),
		...overrides,
	};
	const { container, rerender } = render(ComposerBottomBar, {
		permission: {
			options: buildPermissionOptions(['default', 'bypassPermissions']),
			selected: 'default',
			onSelect: vi.fn(),
		},
		effort: { options: buildThinkingOptions(['none', 'high']), selected: 'none', onSelect: vi.fn() },
		scriptPermission: settings,
	});
	ResizeObserverHarness.emit(container.querySelector<HTMLElement>('[data-composer-toolbar]')!, 44);
	await tick();
	const more = screen.getByRole('button', { name: /^More model settings/ });
	await fireEvent.click(more);
	const entry = await screen.findByRole('menuitem', { name: /^Script permissions:/ });
	await fireEvent.keyDown(entry, { key: 'ArrowRight' });
	const custom = await screen.findByRole('menuitemradio', { name: /^Custom / });
	return { settings, rerender, more, entry, custom };
}

async function expectKeyboardNavigation() {
	const first = screen.getByRole('menuitemradio', { name: /^Use executor settings/ });
	await waitFor(() => expect(document.activeElement).toBe(first));
	await fireEvent.keyDown(first, { key: 'ArrowDown' });
	expect(document.activeElement).toBe(screen.getByRole('menuitemradio', { name: /^Off / }));
}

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

	it.each(['Save', 'Cancel'])('returns focus to overflow after Custom %s', async (action) => {
		const { settings, more, custom } = await openFoldedPicker();
		await fireEvent.click(custom);
		await screen.findByRole('dialog', { name: 'Custom Script permissions' });
		await fireEvent.click(screen.getByRole('button', { name: action }));
		await waitFor(() => expect(document.activeElement).toBe(more));
		expect(settings.onChange).toHaveBeenCalledTimes(action === 'Save' ? 1 : 0);
	});

	it('keeps the submenu available while retrying missing limits', async () => {
		const onRetryLimits = vi.fn();
		const { settings, rerender, custom, more } = await openFoldedPicker({
			ceiling: undefined,
			presetsRequireLimits: false,
			onRetryLimits,
		});
		const retry = screen.getByRole('menuitem', { name: /limits are unavailable/ });
		retry.focus();
		await fireEvent.click(retry);
		expect(onRetryLimits).toHaveBeenCalledOnce();
		expect(more.getAttribute('aria-expanded')).toBe('true');
		await rerender({ scriptPermission: { ...settings, limitsLoading: true } });
		expect(screen.getByText('Loading Script limits…')).toBeTruthy();
		expect(screen.getByRole('menuitemradio', { name: /^Standard / }).getAttribute('aria-disabled')).not.toBe('true');
		expect(custom.isConnected).toBe(true);
		expect(custom.getAttribute('aria-disabled')).toBe('true');
		const ceiling = scriptPolicyFixture('deny', { enabled: false });
		await rerender({ scriptPermission: { ...settings, ceiling } });
		expect(screen.getByText(/Script is Off for this executor/)).toBeTruthy();
		expect(custom.getAttribute('aria-disabled')).not.toBe('true');
		await expectKeyboardNavigation();
	});

	it.each([{ resetKey: 'policy-2' }, { targetKey: 'chat-2' }])('closes only the submenu on %o', async (change) => {
		const { settings, rerender, entry, custom } = await openFoldedPicker({ targetKey: 'chat-1' });
		custom.focus();
		await rerender({ scriptPermission: { ...settings, ...change } });
		await waitFor(() => expect(custom.isConnected).toBe(false));
		expect(document.activeElement).toBe(entry);
	});

	it('offers keyboard retry before loading the first policy and keeps the submenu open', async () => {
		const onRefresh = vi.fn();
		const onRetryLimits = vi.fn();
		const { settings, rerender, custom } = await openFoldedPicker({
			targetKey: 'chat-1',
			resetKey: 'loading',
			ceiling: undefined,
			error: 'Policy failed',
			disabled: true,
			onRefresh,
			onRetryLimits,
		});
		const retry = screen.getByRole('menuitem', { name: 'Policy failed Retry' });
		await waitFor(() => expect(document.activeElement).toBe(retry));
		expect(onRefresh).not.toHaveBeenCalled();
		await fireEvent.keyDown(retry, { key: 'Enter' });
		expect(onRetryLimits).toHaveBeenCalledOnce();
		await rerender({ scriptPermission: { ...settings, busy: true } });
		expect(document.activeElement).toBe(retry);
		await rerender({ scriptPermission: settings });
		expect(document.activeElement).toBe(retry);
		await fireEvent.keyDown(retry, { key: 'Enter' });
		const loaded = {
			...settings, error: null, disabled: false, resetKey: 'policy-1', ceiling: scriptPolicyFixture(),
		};
		await rerender({ scriptPermission: loaded });
		await expectKeyboardNavigation();
		expect(custom.isConnected).toBe(true);
		await rerender({ scriptPermission: { ...loaded, resetKey: 'policy-2' } });
		await waitFor(() => expect(custom.isConnected).toBe(false));
	});

	it('recovers focus when a background refresh removes a focused notice', async () => {
		const { settings, rerender } = await openFoldedPicker({
			value: 'standard', ceiling: undefined, onRetryLimits: vi.fn(),
		});
		const retry = screen.getByRole('menuitem', { name: /limits are unavailable/ });
		retry.focus();
		await rerender({ scriptPermission: { ...settings, ceiling: scriptPolicyFixture() } });
		await expectKeyboardNavigation();
		expect(screen.getByRole('menuitemradio', { checked: true }).textContent).toContain('Standard');
	});

	it('returns focus to the trigger when Retry loads a new policy revision', async () => {
		const { settings, entry, rerender } = await openFoldedPicker({
			targetKey: 'chat-1', error: 'Policy failed', disabled: true, onRetryLimits: vi.fn(),
		});
		const retry = screen.getByRole('menuitem', { name: 'Policy failed Retry' });
		await waitFor(() => expect(document.activeElement).toBe(retry));
		await fireEvent.keyDown(retry, { key: 'Enter' });
		await rerender({ scriptPermission: { ...settings, error: null, disabled: false, resetKey: 'policy-2' } });
		await waitFor(() => expect(document.activeElement).toBe(entry));
		expect(entry.getAttribute('aria-expanded')).toBe('false');
	});

	it('returns focus to overflow if Script is removed during the Custom handoff', async () => {
		const { custom, rerender, more } = await openFoldedPicker();
		custom.focus();
		await tick();
		await Promise.all([fireEvent.click(custom), rerender({ scriptPermission: undefined })]);
		await waitFor(() => expect(document.activeElement).toBe(more));
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it.each([{ limitsLoading: true }, { resetKey: 'policy-2' }])('aborts the Custom handoff on %o', async (change) => {
		const { settings, rerender, more, custom } = await openFoldedPicker();
		custom.focus();
		await Promise.all([
			fireEvent.click(custom),
			rerender({ scriptPermission: { ...settings, ...change } }),
		]);
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(more));
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('keeps failed refreshes retryable and blocks changes while busy', async () => {
		const onRefresh = vi.fn();
		const onRetryLimits = vi.fn();
		const { settings, rerender, custom } = await openFoldedPicker({ onRefresh, onRetryLimits });
		custom.focus();
		await rerender({ scriptPermission: { ...settings, disabled: true, error: 'Policy failed' } });
		expect(document.activeElement).toBe(custom);
		expect(custom.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Policy failed Retry' }));
		expect(onRefresh).toHaveBeenCalledOnce();
		expect(onRetryLimits).toHaveBeenCalledOnce();
		await rerender({ scriptPermission: { ...settings, busy: true } });
		await fireEvent.click(screen.getByRole('menuitemradio', { name: /^Off / }));
		expect(settings.onChange).not.toHaveBeenCalled();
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
		expect(onChange).toHaveBeenCalledExactlyOnceWith('off');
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

		component.updatePolicy('off', 'policy-2');

		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Script permissions: Off' })).toBeTruthy();
	});
});
