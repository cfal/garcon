import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import ProviderProxyDialog, { type ProxyTarget } from '../ProviderProxyDialog.svelte';

function fixture(): ProxyTarget {
	return {
		label: 'Claude · Local',
		policy: { mode: 'custom', httpProxy: 'http://original', noProxy: '' },
		kind: 'agent',
		save: vi.fn(),
	};
}

function opencode(policy: ProxyTarget['policy']): ProxyTarget {
	return { label: 'OpenCode · Local', policy, kind: 'opencode', save: vi.fn() };
}

afterEach(() => {
	cleanup();
	document.body.innerHTML = '';
});

it('offers only Inherit for OpenCode and explains why', async () => {
	const target = opencode({ mode: 'inherit' });
	render(ProviderProxyDialog, { props: { target } });
	await fireEvent.click(screen.getByText('Configure proxy (Inherit)'));
	await screen.findByText('OpenCode · Local');
	expect(screen.getByText('Mode · Inherit')).toBeTruthy();
	expect(screen.queryByRole('combobox')).toBeNull();
	expect(screen.queryByText('Direct')).toBeNull();
	expect(screen.queryByText('Custom')).toBeNull();
	expect(screen.queryByLabelText('Proxy for HTTP destinations')).toBeNull();
	expect(
		screen.getByText(
			'OpenCode uses a shared background service, so Garcon cannot set a proxy for it and only Inherit is available.',
		),
	).toBeTruthy();
	expect(screen.queryByText(/Running processes keep their original settings/)).toBeNull();
	expect(screen.queryByText(/until the server is idle/)).toBeNull();
	expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(true);
});

it('resets a stored Direct or Custom choice for OpenCode to Inherit', async () => {
	for (const [mode, label] of [
		['direct', 'Direct'],
		['custom', 'Custom'],
	] as const) {
		cleanup();
		const target = opencode(
			mode === 'direct' ? { mode } : { mode, httpProxy: 'http://original', noProxy: '' },
		);
		render(ProviderProxyDialog, { props: { target } });
		await fireEvent.click(screen.getByText(`Configure proxy (${label})`));
		await screen.findByText('OpenCode · Local');
		expect(screen.getByText('Mode · Inherit')).toBeTruthy();
		expect(screen.queryByRole('combobox')).toBeNull();
		expect(screen.queryByLabelText('Proxy for HTTP destinations')).toBeNull();
		expect(
			screen.getByText(`The saved ${label} choice is not applied. Save to reset it to Inherit.`),
		).toBeTruthy();
		const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
		expect(save.disabled).toBe(false);
		await fireEvent.click(save);
		expect(target.save).toHaveBeenCalledExactlyOnceWith({ mode: 'inherit' });
	}
});

it('keeps the mode selector and the general notice for other agents', async () => {
	const target = fixture();
	render(ProviderProxyDialog, { props: { target } });
	await fireEvent.click(screen.getByText('Configure proxy (Custom)'));
	await screen.findByText('Claude · Local');
	expect(screen.getByRole('combobox', { name: 'Mode' }).textContent).toContain('Custom');
	expect(
		screen.getByText(
			/New processes use these settings. Running processes keep their original settings/,
		),
	).toBeTruthy();
	expect(screen.queryByText(/shared background service/)).toBeNull();
});

it('keeps the initial draft and owner through invalidation and validates form submissions', async () => {
	const target = fixture();
	const view = render(ProviderProxyDialog, { props: { target } });
	await fireEvent.click(screen.getByText('Configure proxy (Custom)'));
	const address = await screen.findByLabelText('Proxy for HTTP destinations');
	expect((screen.getByLabelText('Bypass (NO_PROXY)') as HTMLInputElement).value).toBe('');
	await fireEvent.input(address, { target: { value: 'http://invalid/path' } });
	await fireEvent.submit(address.closest('form')!);
	expect(target.save).not.toHaveBeenCalled();
	const replacement: ProxyTarget = { ...fixture(), label: 'Claude · Remote', policy: { mode: 'direct' } };
	await view.rerender({ target: replacement });
	expect(screen.getByText('Configure proxy (Direct)')).toBeTruthy();
	expect((address as HTMLInputElement).value).toBe('http://invalid/path');
	expect(screen.getByText('Claude · Local')).toBeTruthy();
	await fireEvent.input(address, { target: { value: 'HTTP://NEW:80/' } });
	await fireEvent.submit(address.closest('form')!);
	expect(replacement.save).not.toHaveBeenCalled();
	expect(target.save).toHaveBeenCalledWith({ mode: 'custom', httpProxy: 'http://new', noProxy: '' });
});

it('hides custom fields for direct and cancels without writing', async () => {
	const target = fixture();
	target.policy = { mode: 'direct' };
	render(ProviderProxyDialog, { props: { target } });
	await fireEvent.click(screen.getByText('Configure proxy (Direct)'));
	await screen.findByText('Cancel');
	expect(screen.queryByLabelText('Proxy for HTTP destinations')).toBeNull();
	await fireEvent.click(screen.getByText('Cancel'));
	expect(target.save).not.toHaveBeenCalled();
});

it('requires reopening after a concurrent edit', async () => {
	const target = fixture();
	target.save = vi.fn().mockRejectedValue(new ApiError(409, 'Conflict'));
	render(ProviderProxyDialog, { props: { target } });
	await fireEvent.click(screen.getByText('Configure proxy (Custom)'));
	await fireEvent.click(await screen.findByText('Save'));
	expect(await screen.findByText(/Settings changed elsewhere/)).toBeTruthy();
	await fireEvent.submit(screen.getByText('Save').closest('form')!);
	expect(target.save).toHaveBeenCalledTimes(1);
});
