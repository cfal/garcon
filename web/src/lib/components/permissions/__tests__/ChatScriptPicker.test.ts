import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	scriptPreset,
	type EffectiveScriptPolicy,
	type ScriptPermissions,
} from '$shared/script-permissions';
import { scriptPolicyFixture } from '../../../../test/script-policy';
import ChatScriptPickerTestHost from './ChatScriptPickerTestHost.svelte';

let originalMatchMedia: typeof window.matchMedia | undefined;

function installMatchMedia(narrow: boolean): void {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		writable: true,
		value: vi.fn((query: string) => ({
			matches: query.startsWith('(max-width:') ? narrow : false,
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

function policy(value: 'allow' | 'ask' | 'deny'): EffectiveScriptPolicy {
	return scriptPolicyFixture(value);
}

async function openCustom(): Promise<void> {
	await fireEvent.click(await screen.findByRole('button', { name: /^Custom Choose each action/ }));
	await screen.findByRole('dialog', { name: 'Custom Script permissions' });
}

async function openIconPicker(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: /^Script permissions:/ }));
	await screen.findByRole('button', { name: /^Use executor settings / });
}

async function expectOverflowClosed(): Promise<void> {
	await waitFor(() => {
		for (const menu of document.querySelectorAll('[role="menu"]')) {
			expect(menu.getAttribute('data-state')).toBe('closed');
		}
	});
}

async function expectPickerDialogClosed(): Promise<void> {
	await waitFor(() => {
		const dialog = document.querySelector('[data-slot="chat-script-picker-dialog"]');
		if (dialog) expect(dialog.getAttribute('data-state')).toBe('closed');
	});
}

describe('ChatScriptPicker', () => {
	beforeEach(() => {
		clearBitsDismissableLayers();
		originalMatchMedia = window.matchMedia;
		installMatchMedia(false);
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

	it('offers all six choices and emits the Read-only preset name', async () => {
		const onChange = vi.fn();
		const ceiling = policy('allow');
		ceiling.rules.read_chats = { value: 'deny' };
		render(ChatScriptPickerTestHost, { ceiling, onChange });
		const trigger = screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		});
		expect(trigger.tagName).toBe('BUTTON');
		expect(trigger.getAttribute('data-composer-control')).toBe('script-permission');
		trigger.focus();
		expect(document.activeElement).toBe(trigger);
		await fireEvent.click(trigger);
		expect(await screen.findByRole('heading', { name: 'Script permissions' })).toBeTruthy();
		expect(screen.queryByText('Script permissions: Use executor settings')).toBeNull();

		for (const choice of ['executor', 'off', 'read-only', 'standard', 'privileged', 'custom']) {
			const button = document.querySelector(`[data-script-permission-choice="${choice}"]`);
			expect(button?.firstElementChild?.localName).toBe('svg');
		}
		await fireEvent.click(screen.getByRole('button', { name: /^Read-only / }));
		expect(onChange).toHaveBeenCalledExactlyOnceWith('read-only');
		await waitFor(() => expect(screen.queryByRole('button', { name: /^Off / })).toBeNull());
	});

	it('shows selected, limit and effective values, treats missing Custom rules as Deny and offers Ask on every rule', async () => {
		const onChange = vi.fn();
		const ceiling = policy('allow');
		ceiling.rules.read_chats = { value: 'deny' };
		ceiling.rules.run_child_chats = { value: 'ask' };
		const value: ScriptPermissions = {
			rules: { read_chats: 'allow', run_child_chats: 'allow' },
		};
		render(ChatScriptPickerTestHost, { value, ceiling, onChange });
		await openIconPicker();
		await openCustom();

		const readChoice = screen.getByRole('combobox', {
			name: 'Read and search chats',
		}) as HTMLSelectElement;
		expect(readChoice.value).toBe('allow');
		expect(document.querySelector('[data-script-limit="read_chats"]')?.textContent).toContain(
			'Limit: Deny',
		);
		expect(document.querySelector('[data-script-effective="read_chats"]')?.textContent).toContain(
			'Effective: Deny',
		);
		expect(
			document.querySelector('[data-script-effective="run_child_chats"]')?.textContent,
		).toContain('Effective: Ask');
		expect(
			(screen.getByRole('combobox', { name: 'Message other chats' }) as HTMLSelectElement).value,
		).toBe('deny');
		for (const select of screen.getAllByRole('combobox')) {
			expect(
				Array.from((select as HTMLSelectElement).options).map((option) => option.value),
			).toEqual(['allow', 'ask', 'deny']);
		}
		expect(
			screen.getByText(
				'Ask requires someone to answer. Deny blocks the operation. Allow saves snippets without approval. For changes to stored script data, Allow skips approval only when the agent runs tools in Bypass Permissions.',
			),
		).toBeTruthy();

		expect(
			screen.getByText(
				"Unless Script is Off, a chat can always save its own state, add notes to itself and read its children's results.",
			),
		).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(onChange).toHaveBeenCalledExactlyOnceWith({
			rules: { ...scriptPreset('off'), run_child_chats: 'ask' },
		});
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it.each(['Cancel', 'Escape'])('discards an edited Custom draft on %s', async (action) => {
		const onChange = vi.fn();
		const ceiling = policy('allow');
		ceiling.rules.read_chats = { value: 'deny' };
		const value: ScriptPermissions = { rules: { read_chats: 'allow' } };
		render(ChatScriptPickerTestHost, { value, ceiling, onChange });
		await openIconPicker();
		await openCustom();
		const readChoice = screen.getByRole('combobox', {
			name: 'Read and search chats',
		}) as HTMLSelectElement;
		await fireEvent.change(readChoice, { target: { value: 'ask' } });
		expect(readChoice.value).toBe('ask');

		if (action === 'Cancel') await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		else await fireEvent.keyDown(window, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onChange).not.toHaveBeenCalled();

		await openIconPicker();
		await openCustom();
		expect(
			(screen.getByRole('combobox', { name: 'Read and search chats' }) as HTMLSelectElement).value,
		).toBe('allow');
	});

	it('closes a stale Custom draft when the saved choice changes without changing resetKey', async () => {
		const onChange = vi.fn();
		const ceiling = policy('allow');
		const view = render(ChatScriptPickerTestHost, { ceiling, onChange });
		await openIconPicker();
		await openCustom();
		await fireEvent.change(
			screen.getByRole('combobox', { name: 'Start, resume and stop child chats' }),
			{
				target: { value: 'deny' },
			},
		);
		await view.rerender({ value: 'executor', ceiling: policy('allow'), onChange });
		expect(screen.getByRole('dialog', { name: 'Custom Script permissions' })).toBeTruthy();
		await view.rerender({ value: 'off', ceiling: policy('allow'), onChange });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onChange).not.toHaveBeenCalled();
	});

	it('closes a stale Custom draft when its opening ceiling changes', async () => {
		const onChange = vi.fn();
		const view = render(ChatScriptPickerTestHost, { ceiling: policy('allow'), onChange });
		await openIconPicker();
		await openCustom();
		await view.rerender({ value: 'executor', ceiling: policy('deny'), onChange });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onChange).not.toHaveBeenCalled();
	});

	it('keeps Off and inheritance available without limits and exposes refresh retry', async () => {
		const onChange = vi.fn();
		const onRetryLimits = vi.fn();
		const onOpen = vi.fn();
		const view = render(ChatScriptPickerTestHost, {
			limitsAvailable: false,
			limitsLoading: true,
			onRetryLimits,
			onOpen,
			onChange,
		});
		await openIconPicker();
		expect(onOpen).toHaveBeenCalledOnce();
		expect(screen.getByText('Loading Script limits…')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
		expect((screen.getByRole('button', { name: /^Off / }) as HTMLButtonElement).disabled).toBe(
			false,
		);
		expect(
			(screen.getByRole('button', { name: /^Use executor settings / }) as HTMLButtonElement)
				.disabled,
		).toBe(false);
		for (const name of ['Read-only', 'Standard', 'Privileged', 'Custom']) {
			expect(
				(screen.getByRole('button', { name: new RegExp(`^${name} `) }) as HTMLButtonElement)
					.disabled,
			).toBe(true);
		}

		await view.rerender({
			limitsAvailable: false,
			limitsLoading: false,
			onRetryLimits,
			onOpen,
			onChange,
		});
		expect(screen.getByText(/Script limits are unavailable/)).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(onRetryLimits).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByRole('button', { name: /^Standard / }));
		expect(onChange).not.toHaveBeenCalled();
	});

	it('closes both surfaces and discards Custom edits when the target changes', async () => {
		const onChange = vi.fn();
		const view = render(ChatScriptPickerTestHost, { onChange });
		await openIconPicker();
		await openCustom();
		await view.rerender({ value: 'off', resetKey: 'target-two', onChange });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Script permissions: Off' })).toBeTruthy();
	});

	it('keeps Custom open after a narrow overflow and picker dialog close', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();
		render(ChatScriptPickerTestHost, { variant: 'menu', onChange });
		const overflowTrigger = screen.getByRole('button', { name: 'More settings' });
		await fireEvent.click(overflowTrigger);
		await fireEvent.click(screen.getByRole('menuitem', { name: /Script permissions:/ }));
		await screen.findByRole('dialog', { name: 'Script permissions' });
		await expectOverflowClosed();

		await openCustom();
		await expectOverflowClosed();
		await expectPickerDialogClosed();
		expect(screen.getByRole('dialog', { name: 'Custom Script permissions' })).toBeTruthy();
		await fireEvent.keyDown(window, { key: 'Escape' });
		await waitFor(() => {
			expect(screen.queryByRole('dialog')).toBeNull();
			expect(document.activeElement).toBe(overflowTrigger);
		});
		expect(onChange).not.toHaveBeenCalled();
	});

	it.each([false, true])(
		'restores inline focus through a delayed save (narrow viewport: %s)',
		async (narrow) => {
			installMatchMedia(narrow);
			const onChange = vi.fn();
			const view = render(ChatScriptPickerTestHost, { disableDuringSave: true, onChange });
			const trigger = screen.getByRole('button', {
				name: 'Script permissions: Use executor settings',
			}) as HTMLButtonElement;
			const focusDisabled: boolean[] = [];
			const focus = trigger.focus.bind(trigger);
			trigger.focus = (options) => {
				focusDisabled.push(trigger.disabled);
				focus(options);
			};
			trigger.focus();
			await fireEvent.click(trigger);
			focusDisabled.length = 0;
			await fireEvent.click(screen.getByRole('button', { name: /^Off / }));
			await waitFor(() => expect(screen.queryByRole('button', { name: /^Standard / })).toBeNull());
			expect(onChange).toHaveBeenCalledExactlyOnceWith('off');
			expect(focusDisabled.at(-1)).toBe(false);
			expect(document.activeElement).toBe(trigger);
			view.component.completeSave();
			await waitFor(() => expect(document.activeElement).toBe(trigger));
		},
	);

	it('restores inline focus after a delayed Custom save', async () => {
		const onChange = vi.fn();
		const view = render(ChatScriptPickerTestHost, { disableDuringSave: true, onChange });
		const trigger = screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		});
		trigger.focus();
		await openIconPicker();
		await openCustom();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		view.component.completeSave();
		await waitFor(() => expect(document.activeElement).toBe(trigger));
	});

	it('restores the overflow anchor after a preset save', async () => {
		const onChange = vi.fn();
		render(ChatScriptPickerTestHost, { variant: 'menu', onChange });
		const overflowTrigger = screen.getByRole('button', { name: 'More settings' });
		await fireEvent.click(overflowTrigger);
		await fireEvent.click(screen.getByRole('menuitem', { name: /Script permissions:/ }));
		await screen.findByRole('dialog', { name: 'Script permissions' });
		await fireEvent.click(screen.getByRole('button', { name: /^Standard / }));
		await waitFor(() => {
			expect(screen.queryByRole('dialog')).toBeNull();
			expect(document.activeElement).toBe(overflowTrigger);
		});
	});

	it('shows a retained snapshot refresh failure and guards retry while loading', async () => {
		const onChange = vi.fn();
		const onRetryLimits = vi.fn();
		const view = render(ChatScriptPickerTestHost, { onRetryLimits, onChange });
		await openIconPicker();
		await view.rerender({
			error: 'Synthetic refresh failure',
			disabled: true,
			limitsLoading: false,
			onRetryLimits,
			onChange,
		});
		expect(screen.getByRole('alert').textContent).toContain('Synthetic refresh failure');
		expect((screen.getByRole('button', { name: /^Off / }) as HTMLButtonElement).disabled).toBe(
			true,
		);
		const retry = screen.getByRole('button', { name: 'Retry' });
		expect(retry.getAttribute('aria-disabled')).toBe('false');
		await fireEvent.click(retry);
		expect(onRetryLimits).toHaveBeenCalledOnce();
		await view.rerender({
			error: 'Synthetic refresh failure',
			disabled: true,
			limitsLoading: true,
			onRetryLimits,
			onChange,
		});
		expect(retry.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(retry);
		expect(onRetryLimits).toHaveBeenCalledOnce();
	});

	it('keeps a stale Custom draft recoverable without allowing its save', async () => {
		const onChange = vi.fn();
		const onRetryLimits = vi.fn();
		const view = render(ChatScriptPickerTestHost, { onRetryLimits, onChange });
		await openIconPicker();
		await openCustom();
		await view.rerender({
			error: 'Synthetic Custom refresh failure',
			disabled: true,
			limitsLoading: false,
			onRetryLimits,
			onChange,
		});
		const custom = screen.getByRole('dialog', { name: 'Custom Script permissions' });
		expect(within(custom).getByRole('alert').textContent).toContain(
			'Synthetic Custom refresh failure',
		);
		const save = within(custom).getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		expect(save.disabled).toBe(true);
		await fireEvent.click(save);
		expect(onChange).not.toHaveBeenCalled();
		const retry = within(custom).getByRole('button', { name: 'Retry' });
		await fireEvent.click(retry);
		expect(onRetryLimits).toHaveBeenCalledOnce();
		await view.rerender({
			error: 'Synthetic Custom refresh failure',
			disabled: true,
			limitsLoading: true,
			onRetryLimits,
			onChange,
		});
		expect(retry.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(retry);
		expect(onRetryLimits).toHaveBeenCalledOnce();
	});

	it('does not open from a disabled icon trigger', async () => {
		const onChange = vi.fn();
		render(ChatScriptPickerTestHost, { disabled: true, onChange });
		const trigger = screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		}) as HTMLButtonElement;
		expect(trigger.disabled).toBe(true);
		await fireEvent.click(trigger);
		expect(screen.queryByRole('button', { name: /^Read-only / })).toBeNull();
		expect(onChange).not.toHaveBeenCalled();
	});

	it('describes Off as turning Script off rather than denying each action', async () => {
		render(ChatScriptPickerTestHost, { onChange: vi.fn() });
		await openIconPicker();
		expect(screen.getByText('Turn Script off.')).toBeTruthy();
		expect(screen.queryByText('Deny every Script action.')).toBeNull();
		expect(
			screen.getByText('Allow reading chats and tickets and deny all other rules.'),
		).toBeTruthy();
	});

	it('lets named presets be chosen in New Chat mode while limits load or fail, gating only Custom', async () => {
		const onChange = vi.fn();
		const onRetryLimits = vi.fn();
		const view = render(ChatScriptPickerTestHost, {
			presetsRequireLimits: false,
			limitsAvailable: false,
			limitsLoading: true,
			onRetryLimits,
			onChange,
		});
		await openIconPicker();
		for (const name of ['Use executor settings', 'Off', 'Read-only', 'Standard', 'Privileged']) {
			expect(
				(screen.getByRole('button', { name: new RegExp(`^${name} `) }) as HTMLButtonElement)
					.disabled,
			).toBe(false);
		}
		expect((screen.getByRole('button', { name: /^Custom / }) as HTMLButtonElement).disabled).toBe(
			true,
		);

		await view.rerender({
			presetsRequireLimits: false,
			limitsAvailable: false,
			limitsLoading: false,
			onRetryLimits,
			onChange,
		});
		expect(
			screen.getByText(
				'Script limits are unavailable. Retry, or choose Off or Use executor settings.',
			),
		).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /^Standard / }));
		expect(onChange).toHaveBeenCalledExactlyOnceWith('standard');

		await fireEvent.click(screen.getByRole('button', { name: /^Script permissions:/ }));
		await fireEvent.click(screen.getByRole('button', { name: /^Read-only / }));
		expect(onChange).toHaveBeenLastCalledWith('read-only');
	});

	it('shows that Script is Off by the ceiling in both the picker and Custom dialog', async () => {
		const notice =
			'Script is Off for this executor or launch limit, so these choices have no effect until it is turned on.';
		const view = render(ChatScriptPickerTestHost, {
			ceiling: scriptPolicyFixture('deny'),
			onChange: vi.fn(),
		});
		expect(screen.queryByText(notice)).toBeNull();
		await view.rerender({
			ceiling: scriptPolicyFixture('deny', { enabled: false }),
			onChange: vi.fn(),
		});
		await openIconPicker();
		expect(screen.getByText(notice)).toBeTruthy();
		await openCustom();
		const dialog = screen.getByRole('dialog', { name: 'Custom Script permissions' });
		expect(within(dialog).getByText(notice)).toBeTruthy();
	});
});
