import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import LazyDialogTestHost from './LazyDialogTestHost.svelte';

describe('LazyDialog', () => {
	it('renders the loaded dialog content', async () => {
		render(LazyDialogTestHost, { load: () => Promise.resolve('ready') });

		expect(await screen.findByText('Dialog loaded ready')).toBeTruthy();
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('retries and closes from the modal failure fallback', async () => {
		const onClose = vi.fn();
		const load = vi
			.fn<() => Promise<string>>()
			.mockRejectedValueOnce(new Error('chunk failed'))
			.mockResolvedValueOnce('recovered');
		render(LazyDialogTestHost, { load, onClose, label: m.settings_title() });

		const dialog = await screen.findByRole('dialog', {
			name: m.settings_title(),
			description: m.lazy_content_load_failed(),
		});
		const descriptionId = dialog.getAttribute('aria-describedby');
		expect(
			within(dialog).getByText(m.lazy_content_load_failed(), { ignore: `[id="${descriptionId}"]` }),
		).toBeTruthy();
		expect(screen.getByRole('button', { name: m.common_reload_application() })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(await screen.findByText('Dialog loaded recovered')).toBeTruthy();
		expect(load).toHaveBeenCalledTimes(2);

		const secondLoad = vi.fn(() => Promise.reject(new Error('chunk failed again')));
		const second = render(LazyDialogTestHost, { load: secondLoad, onClose });
		await fireEvent.click(await screen.findByRole('button', { name: m.common_close() }));
		expect(onClose).toHaveBeenCalledOnce();
		second.unmount();
	});

	it('closes on Escape and restores the original opener after a failed retry', async () => {
		const opener = document.createElement('button');
		document.body.append(opener);
		opener.focus();
		const load = vi.fn(() => Promise.reject(new Error('chunk failed')));
		const onClose = vi.fn(() => view.unmount());
		const view = render(LazyDialogTestHost, { load, onClose });
		const retry = await screen.findByRole('button', { name: m.common_retry() });
		retry.focus();
		await fireEvent.click(retry);
		await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
		const next = await screen.findByRole('button', { name: m.common_retry() });
		next.focus();
		await fireEvent.keyDown(next, { key: 'Escape' });
		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		await waitFor(() => expect(document.activeElement).toBe(opener));
		opener.remove();
	});

	it('omits Close when the dialog is required', async () => {
		render(LazyDialogTestHost, { load: () => Promise.reject(new Error('chunk failed')) });

		expect(await screen.findByRole('dialog', { name: m.lazy_content_load_failed() })).toBeTruthy();
		expect(screen.queryByRole('button', { name: m.common_close() })).toBeNull();
		await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
		expect(screen.getByRole('dialog')).toBeTruthy();
	});
});
