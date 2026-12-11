import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { BrowserPolicyApi } from '$lib/api/browser.js';
import { BrowserPolicyEditor } from '$lib/browser/policy/browser-policy-editor.svelte.js';
import type { BrowserAgentPolicy } from '$shared/browser';
import BrowserPolicySettingsSection from '../BrowserPolicySettingsSection.svelte';

const policy: BrowserAgentPolicy = {
	defaults: { access: 'allow', downloads: 'allow', uploads: 'deny' },
	sites: [],
};

function setup(save: BrowserPolicyApi['save']) {
	const api = {
		read: vi.fn<BrowserPolicyApi['read']>(async () => policy),
		save: vi.fn<BrowserPolicyApi['save']>(save),
	} satisfies BrowserPolicyApi;
	let next = 0;
	const editor = new BrowserPolicyEditor({ api, createId: () => `rule-${++next}` });
	render(BrowserPolicySettingsSection, { editor });
	return api;
}

afterEach(cleanup);

describe('BrowserPolicySettingsSection', () => {
	it('explains that the policy governs agents and saves a valid site rule', async () => {
		const api = setup(async (saved) => saved);
		expect(await screen.findByText(/do not restrict people/)).toBeTruthy();
		const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
		expect(save.disabled).toBe(true);

		await fireEvent.click(screen.getByRole('button', { name: 'Add site rule' }));
		const pattern = screen.getByRole<HTMLInputElement>('textbox', { name: 'Site pattern 1' });
		expect(screen.getByText('Enter a site pattern.')).toBeTruthy();
		expect(save.disabled).toBe(true);
		await fireEvent.input(pattern, { target: { value: 'example.com/admin' } });
		expect(pattern.getAttribute('aria-invalid')).toBe('true');
		await fireEvent.input(pattern, { target: { value: '*.example.com' } });
		expect(pattern.getAttribute('aria-invalid')).toBeNull();
		const uploads = screen.getAllByRole<HTMLSelectElement>('combobox', { name: 'Uploads' }).at(-1)!;
		await fireEvent.change(uploads, { target: { value: 'allow' } });

		expect(save.disabled).toBe(false);
		await fireEvent.click(save);
		expect(api.save).toHaveBeenCalledWith({
			defaults: policy.defaults,
			sites: [{ pattern: '*.example.com', access: null, downloads: null, uploads: 'allow' }],
		});
		expect(await screen.findByText('Saved.')).toBeTruthy();
	});

	it('shows the controller validation error inline and keeps the draft', async () => {
		setup(async () => {
			throw new Error('Invalid site pattern "x". Use a host such as example.com.');
		});
		const access = await screen.findByRole<HTMLSelectElement>('combobox', { name: 'Agent access' });
		await fireEvent.change(access, { target: { value: 'deny' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() =>
			expect(screen.getByRole('alert').textContent).toContain('Invalid site pattern'),
		);
		expect(screen.queryByText('Saved.')).toBeNull();
		expect(access.value).toBe('deny');
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(false);
	});
});
