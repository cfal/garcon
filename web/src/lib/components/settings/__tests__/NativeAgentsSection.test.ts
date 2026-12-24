import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import NativeAgentsSection, { type NativeAgentsAuth } from '../NativeAgentsSection.svelte';

const SIGNED_OUT = { authenticated: false, canReauth: true, label: '', loading: false, error: null };

function authDouble() {
	return {
		authFor: () => SIGNED_OUT,
		readinessFor: () => undefined,
		deviceAuthFor: () => undefined,
		isLoginPending: () => false,
		handleLogin: vi.fn(async () => undefined),
		completeLogin: vi.fn(async () => undefined),
	} satisfies NativeAgentsAuth;
}

function proxyFor() {
	return { kind: 'agent', label: 'Claude OAuth · Local', policy: { mode: 'inherit' }, save: vi.fn() } as const;
}

describe('NativeAgentsSection', () => {
	it('shows the proxy only after expansion below sign-in and its error', async () => {
		const settingsAuth = { ...authDouble(), authFor: () => ({ ...SIGNED_OUT, error: 'Login failed' }) };
		render(NativeAgentsSection, { settingsAuth, proxyFor });
		expect(screen.queryByRole('button', { name: 'Configure proxy (Inherit)' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Claude OAuth/ }));
		const proxy = await screen.findByRole('button', { name: 'Configure proxy (Inherit)' });
		const content = within(proxy.closest<HTMLElement>('[data-slot="collapsible-content"]')!);
		const signIn = content.getByRole('button', { name: 'Sign in' });
		const error = content.getByRole('alert');
		expect(error.textContent).toContain('Login failed');
		expect(signIn.compareDocumentPosition(proxy) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		expect(error.compareDocumentPosition(proxy) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		await fireEvent.click(signIn);
		expect(settingsAuth.handleLogin).toHaveBeenCalledWith('claude');
	});

	it.each([
		{ offline: true, auth: SIGNED_OUT },
		{ offline: false, auth: { ...SIGNED_OUT, authenticated: true, canReauth: false } },
		{ offline: false, auth: { ...SIGNED_OUT, loading: true } },
	])('allows proxy expansion without exposing unavailable login controls (%j)', async ({ offline, auth }) => {
		const settingsAuth = { ...authDouble(), authFor: () => auth };
		render(NativeAgentsSection, { settingsAuth, proxyFor, offline });
		expect(screen.queryByRole('button', { name: 'Configure proxy (Inherit)' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Claude OAuth/ }));
		expect(screen.queryByRole('button', { name: 'Sign in' })).toBeNull();
		await fireEvent.click(await screen.findByRole('button', { name: 'Configure proxy (Inherit)' }));
		expect(await screen.findByText('Claude OAuth · Local')).toBeTruthy();
		expect(settingsAuth.handleLogin).not.toHaveBeenCalled();
	});

	it('lists the first-party vendor CLIs with in-app sign-in', async () => {
		const settingsAuth = authDouble();
		render(NativeAgentsSection, { settingsAuth });

		for (const name of ['Claude OAuth', 'OpenAI OAuth', 'Antigravity']) expect(screen.getByText(name)).toBeTruthy();
		const signIn = screen.getAllByRole('button', { name: 'Sign in' });
		expect(signIn).toHaveLength(3);
		await fireEvent.click(signIn[2]!);
		expect(settingsAuth.handleLogin).toHaveBeenCalledWith('antigravity');
	});
});
