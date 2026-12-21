import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import PermissionDialogTestHost from './PermissionDialogTestHost.svelte';

describe('PermissionDialog', () => {
	it('retains the draft after a failed save; Cancel discards it and returns focus', async () => {
		const onSave = vi.fn().mockRejectedValue(new Error('Setting did not save'));
		render(PermissionDialogTestHost, { onSave });
		const trigger = screen.getByRole('button', { name: 'Permissions' });
		trigger.focus();
		await fireEvent.click(trigger);
		const select = screen.getByRole('combobox', { name: 'Mode' }) as HTMLSelectElement;
		await fireEvent.change(select, { target: { value: 'custom' } });
		expect(onSave).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect((await screen.findByRole('alert')).textContent?.trim()).toBe('Setting did not save');
		expect(select.value).toBe('custom');
		expect(onSave).toHaveBeenCalledExactlyOnceWith('one', 'custom', expect.any(AbortSignal));

		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(document.activeElement).toBe(trigger));
		await fireEvent.click(trigger);
		expect((screen.getByRole('combobox', { name: 'Mode' }) as HTMLSelectElement).value).toBe('global');
	});

	it('aborts the old target on switch and ignores a reply to that save', async () => {
		const reply = Promise.withResolvers<void>();
		const onSave = vi.fn((_target: string, _value: string, _signal: AbortSignal) => reply.promise);
		const { rerender } = render(PermissionDialogTestHost, { onSave });
		const trigger = screen.getByRole('button', { name: 'Permissions' });
		await fireEvent.click(trigger);
		const save = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		const form = save.form!;
		await fireEvent.submit(form);
		await fireEvent.submit(form);
		expect(onSave).toHaveBeenCalledTimes(1);

		await rerender({ onSave, target: 'two' });
		expect(onSave.mock.calls[0][2].aborted).toBe(true);
		await fireEvent.click(trigger);
		reply.resolve();
		await reply.promise;
		expect(screen.getByRole('dialog', { name: 'Script permissions' })).toBeTruthy();
		expect(onSave).toHaveBeenCalledTimes(1);
	});
});
