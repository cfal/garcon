import { cleanup, render, screen, fireEvent } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { goto } from '$app/navigation';
import { page } from '$lib/mocks/app/state';
import * as m from '$lib/paraglide/messages.js';
import { AuthStore, createAuthStore } from '$lib/stores/auth.svelte.js';
import Layout from '../+layout.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn<typeof goto>() }));
vi.mock('$app/paths', () => ({ resolve: (path: string) => '/tools' + path }));
vi.mock('$lib/stores/auth.svelte.js', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/stores/auth.svelte.js')>()),
	createAuthStore: vi.fn<typeof createAuthStore>(),
}));
vi.mock('../WorkspaceBoot.svelte', () => {
	throw new Error('Boot failed');
});

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

function mountLayout(availability: AuthStore['availability']) {
	const auth = new AuthStore();
	auth.availability = availability;
	if (availability === 'active') auth.presentationOwner = { mode: 'local', key: 'local' };
	vi.spyOn(auth, 'start').mockImplementation(() => {});
	vi.spyOn(auth, 'checkAuthStatus').mockResolvedValue();
	vi.mocked(createAuthStore).mockReturnValue(auth);
	page.url = new URL('https://example.test/tools/chat/a?q=1#post');
	render(Layout);
	return auth;
}

it('redirects to login under the base and keeps the return address relative to the app', () => {
	mountLayout('signed-out');
	expect(goto).toHaveBeenCalledWith('/tools/login?returnTo=%2Fchat%2Fa%3Fq%3D1%23post');
});

it('offers a retry when authentication is unavailable', async () => {
	const auth = mountLayout('repairing');
	expect(screen.getByText(m.auth_reconnecting_title())).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
	expect(auth.checkAuthStatus).toHaveBeenCalledTimes(2);
	expect(goto).not.toHaveBeenCalled();
});

it('explains unavailable storage without offering a retry', () => {
	mountLayout('storage-unavailable');
	expect(screen.getByText(m.auth_storage_unavailable())).toBeTruthy();
	expect(screen.queryByRole('button', { name: m.common_retry() })).toBeNull();
	expect(goto).not.toHaveBeenCalled();
});

it('shows a boot error when the workspace cannot load', async () => {
	mountLayout('active');
	expect((await screen.findByRole('alert')).textContent).toContain(
		m.error_unexpected_description(),
	);
	expect(screen.getByRole('button', { name: m.common_retry() })).toBeTruthy();
});
