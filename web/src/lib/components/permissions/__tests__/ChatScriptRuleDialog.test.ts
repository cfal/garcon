import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { scriptPolicyFixture } from '../../../../test/script-policy';
import ChatScriptRuleDialog from '../ChatScriptRuleDialog.svelte';

afterEach(cleanup);

it('keeps the script rule sheet full width until the fine-pointer breakpoint', async () => {
	render(ChatScriptRuleDialog, {
		value: { rules: {} },
		ceiling: scriptPolicyFixture(),
		onApply: vi.fn(),
		onClose: vi.fn(),
		onCloseAutoFocus: vi.fn(),
	});
	const dialog = await screen.findByRole('dialog');
	expect(dialog.querySelector('[data-script-rule="snippets"]')?.textContent).toContain(
		'Snippets',
	);
	expect(dialog.querySelector('[data-script-rule="preamble_data"]')?.textContent).toContain(
		'Change stored script data across chats',
	);
	expect(dialog.classList.contains('w-[var(--app-width,100%)]')).toBe(true);
	expect(dialog.classList.contains('max-w-none')).toBe(true);
	expect(dialog.classList.contains('sm:max-w-lg')).toBe(false);
	expect(dialog.classList.contains('sm:pointer-fine:max-w-4xl')).toBe(true);
});
