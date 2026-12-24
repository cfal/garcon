import { fireEvent, render, screen } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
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
