import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import LazyContentTestHost from './LazyContentTestHost.svelte';

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((resolvePromise, rejectPromise) => {
		resolve = resolvePromise;
		reject = rejectPromise;
	});
	return { promise, resolve, reject };
}

describe('LazyContent', () => {
	it('renders custom loading content and then the loaded value', async () => {
		const pending = deferred<string>();
		render(LazyContentTestHost, { load: () => pending.promise });

		expect(screen.getByText('Loading fixture')).toBeTruthy();
		pending.resolve('ready');

		expect(await screen.findByText('Loaded ready')).toBeTruthy();
	});

	it('retries a failed load and renders the recovered value', async () => {
		const load = vi
			.fn<() => Promise<string>>()
			.mockRejectedValueOnce(new Error('chunk failed'))
			.mockResolvedValueOnce('recovered');
		render(LazyContentTestHost, { load });

		expect(await screen.findByText(m.lazy_content_load_failed())).toBeTruthy();
		expect(screen.getByRole('button', { name: m.common_reload_application() })).toBeTruthy();
		expect(screen.queryByRole('button', { name: m.workspace_close_view() })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));

		expect(await screen.findByText('Loaded recovered')).toBeTruthy();
		expect(load).toHaveBeenCalledTimes(2);
	});

	it('offers reload and close after a failure', async () => {
		const reload = vi.spyOn(window.location, 'reload').mockImplementation(() => {});
		const onClose = vi.fn();
		render(LazyContentTestHost, {
			load: () => Promise.reject(new Error('chunk failed')),
			onClose,
		});

		await fireEvent.click(await screen.findByRole('button', { name: m.workspace_close_view() }));
		await fireEvent.click(screen.getByRole('button', { name: m.common_reload_application() }));

		expect(onClose).toHaveBeenCalledOnce();
		expect(reload).toHaveBeenCalledOnce();
	});
});
