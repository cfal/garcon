import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { ComponentProps } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import ConfirmDialog from '../ConfirmDialog.svelte';

type Props = ComponentProps<typeof ConfirmDialog>;

afterEach(() => {
	cleanup();
	document.body.replaceChildren();
});

function setup(options: Partial<Props> = {}) {
	const trigger = document.createElement('button');
	document.body.append(trigger);
	trigger.focus();
	const props = {
		open: true,
		title: 'Remove item',
		description: 'This cannot be undone.',
		cancelLabel: 'Cancel',
		confirmLabel: 'Remove',
		onConfirm: vi.fn<Props['onConfirm']>(),
		onCancel: vi.fn<Props['onCancel']>(),
		...options,
	} satisfies Props;
	const view = render(ConfirmDialog, props);
	const cancel = screen.getByRole('button', { name: 'Cancel' });
	const confirm = screen.getByRole('button', { name: 'Remove' });
	return { ...view, ...props, trigger, cancel, confirm };
}

async function outside() {
	const overlay = document.querySelector('[data-slot="dialog-overlay"]');
	if (!overlay) throw new Error('Missing dialog overlay');
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
	try {
		await fireEvent.pointerDown(overlay, {
			button: 0,
			clientX: -1,
			clientY: -1,
			pointerType: 'mouse',
		});
		await vi.runOnlyPendingTimersAsync();
	} finally {
		vi.useRealTimers();
	}
}

it('confirms, shows the failure and allows retry', async () => {
	const { confirm, onConfirm, onCancel, rerender } = setup();
	expect(screen.getByRole('dialog', { name: 'Remove item' })).toBeTruthy();
	expect(screen.getByText('This cannot be undone.')).toBeTruthy();
	await fireEvent.click(confirm);
	expect(onConfirm).toHaveBeenCalledOnce();
	await rerender({ error: 'Removal failed' });
	expect(screen.getByRole('alert').textContent).toBe('Removal failed');
	await fireEvent.click(confirm);
	expect(onConfirm).toHaveBeenCalledTimes(2);
	expect(onCancel).not.toHaveBeenCalled();
});

it.each([undefined, 'cancel', 'confirm'] as const)(
	'focuses %s on open and returns focus on close',
	async (initialFocus) => {
		const { cancel, confirm, trigger, rerender, onCancel, onConfirm } = setup({ initialFocus });
		await waitFor(() =>
			expect(document.activeElement).toBe(initialFocus === 'confirm' ? confirm : cancel),
		);
		await fireEvent.click(cancel);
		expect(onCancel).toHaveBeenCalledOnce();
		expect(onConfirm).not.toHaveBeenCalled();
		await rerender({ open: false });
		await waitFor(() => expect(document.activeElement).toBe(trigger));
	},
);

const dismissals = [
	['Escape', () => fireEvent.keyDown(document, { key: 'Escape' })],
	['outside click', outside],
	['close button', () => fireEvent.click(screen.getByRole('button', { name: 'Close' }))],
] as const;

it.each(dismissals)('requests cancellation once via %s when idle', async (_, dismiss) => {
	const { cancel, onCancel, onConfirm } = setup();
	await waitFor(() => expect(document.activeElement).toBe(cancel));
	await dismiss();
	await waitFor(() => expect(onCancel).toHaveBeenCalledOnce());
	expect(onConfirm).not.toHaveBeenCalled();
});

it.each(dismissals)('ignores %s while pending', async (_, dismiss) => {
	const { cancel, onCancel, onConfirm, rerender } = setup();
	await waitFor(() => expect(document.activeElement).toBe(cancel));
	await rerender({ pending: true });
	await dismiss();
	expect(onCancel).not.toHaveBeenCalled();
	expect(onConfirm).not.toHaveBeenCalled();
	expect(screen.getByRole('dialog').getAttribute('data-state')).toBe('open');
});

it('blocks duplicate confirmation and Cancel while pending', async () => {
	const { cancel, confirm, onCancel, onConfirm, rerender } = setup();
	await fireEvent.click(confirm);
	await rerender({ pending: true });
	expect(confirm).toHaveProperty('disabled', true);
	expect(cancel).toHaveProperty('disabled', true);
	confirm.click();
	cancel.click();
	expect(onCancel).not.toHaveBeenCalled();
	expect(onConfirm).toHaveBeenCalledOnce();
	await rerender({ pending: false });
	await fireEvent.click(cancel);
	expect(onCancel).toHaveBeenCalledOnce();
});

it('allows cancellation when only confirmation is disabled', async () => {
	const { cancel, confirm, onCancel } = setup({ confirmDisabled: true, showCloseButton: false });
	expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
	expect(confirm).toHaveProperty('disabled', true);
	await fireEvent.click(cancel);
	expect(onCancel).toHaveBeenCalledOnce();
});
