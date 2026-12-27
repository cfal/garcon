import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createApiProvider } from '$lib/api/api-providers';
import type { ProviderEditorProfile } from '$shared/api-providers';
import { activeAuthStore, installSession } from '$lib/components/auth/__tests__/auth-test-context';
import ApiKeyProviderSetupTestHost from './ApiKeyProviderSetupTestHost.svelte';

vi.mock('$lib/api/api-providers', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/api-providers')>()),
	createApiProvider: vi.fn(),
}));

async function loseAndRepairSession(
	auth: ReturnType<typeof activeAuthStore>,
	field: HTMLInputElement,
) {
	auth.availability = 'reauth-required';
	await waitFor(() => expect(field.value).toBe(''));
	auth.availability = 'active';
	await tick();
	expect(field.value).toBe('');
}

describe('ApiKeyProviderSetup', () => {
	beforeEach(() => {
		vi.mocked(createApiProvider).mockReset();
	});
	afterEach(() => {
		cleanup();
	});

	it('discards the pasted key and the editor key when the session is lost', async () => {
		const apiKey = 'sk-or-v1-synthetic_key';
		const auth = activeAuthStore();
		render(ApiKeyProviderSetupTestHost, { auth });
		const quickKey = screen.getByLabelText<HTMLInputElement>('Paste an API key');
		await fireEvent.input(quickKey, { target: { value: apiKey } });
		await loseAndRepairSession(auth, quickKey);

		await fireEvent.input(quickKey, { target: { value: apiKey } });
		await fireEvent.click(screen.getByRole('button', { name: 'Review provider' }));
		const editorKey = await screen.findByLabelText<HTMLInputElement>('API key or token');
		expect(editorKey.value).toBe(apiKey);
		await loseAndRepairSession(auth, editorKey);
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(createApiProvider).not.toHaveBeenCalled();
	});

	it('discards both keys when another session replaces the accepted one without a signed-out state', async () => {
		const apiKey = 'sk-or-v1-synthetic_key';
		const auth = activeAuthStore();
		installSession(auth, 1);
		render(ApiKeyProviderSetupTestHost, { auth });
		const quickKey = screen.getByLabelText<HTMLInputElement>('Paste an API key');
		await fireEvent.input(quickKey, { target: { value: apiKey } });
		installSession(auth, 1);
		await tick();
		expect(quickKey.value).toBe(apiKey);
		installSession(auth, 2);
		expect(auth.isAuthenticated).toBe(true);
		await waitFor(() => expect(quickKey.value).toBe(''));

		await fireEvent.input(quickKey, { target: { value: apiKey } });
		await fireEvent.click(screen.getByRole('button', { name: 'Review provider' }));
		const editorKey = await screen.findByLabelText<HTMLInputElement>('API key or token');
		expect(editorKey.value).toBe(apiKey);
		installSession(auth, 2, 'b'.repeat(64));
		expect(auth.isAuthenticated).toBe(true);
		await waitFor(() => expect(editorKey.value).toBe(''));
		expect(createApiProvider).not.toHaveBeenCalled();
	});

	it.each(['not-assigned', 'unknown'] as const)(
		'hands the key to the editor and keeps it open without the key after a %s assignment',
		async (status) => {
			const apiKey = 'sk-or-v1-synthetic_key';
			const providers: ProviderEditorProfile[] = [];
			render(ApiKeyProviderSetupTestHost, {
				readProviders: () => ({
					providers: [...providers],
					assignments: { revision: 0, assignments: {} },
				}),
			});
			const quickKey = screen.getByLabelText<HTMLInputElement>('Paste an API key');
			await fireEvent.input(quickKey, { target: { value: apiKey } });
			await fireEvent.click(screen.getByRole('button', { name: 'Review provider' }));
			const editorKey = await screen.findByLabelText<HTMLInputElement>('API key or token');
			expect(editorKey.value).toBe(apiKey);
			expect(quickKey.value).toBe('');

			const created: ProviderEditorProfile = {
				id: 'synthetic',
				revision: 1,
				proxy: { mode: 'inherit' },
				label: 'OpenRouter',
				createdAt: '',
				updatedAt: '',
				endpoints: [
					{
						id: 'synthetic_openai',
						protocol: 'openai-compatible',
						baseUrl: 'https://example.test/v1',
						defaultModel: 'model',
						models: [],
						supportsImages: false,
						hasApiKey: true,
						configuredHeaderNames: [],
					},
				],
			};
			vi.mocked(createApiProvider).mockImplementationOnce(async () => {
				providers.push(created);
				return {
					...created,
					assignment: { executorIds: ['local'], status, error: 'Assignment incomplete' },
				};
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
			expect(await screen.findByText('Assignment incomplete')).toBeTruthy();
			expect(vi.mocked(createApiProvider).mock.calls[0]?.[0].endpoint.apiKey).toEqual({
				action: 'replace',
				value: apiKey,
			});
			expect(screen.getByRole('dialog')).toBeTruthy();
			expect(screen.getByLabelText<HTMLInputElement>('API key or token').value).toBe('');

			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		},
	);
});
