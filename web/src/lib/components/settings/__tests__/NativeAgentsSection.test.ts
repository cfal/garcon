import { fireEvent, render, screen } from '@testing-library/svelte';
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

describe('NativeAgentsSection', () => {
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
