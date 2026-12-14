import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import PermissionEditor from '../PermissionEditor.svelte';
import type { PermissionEditorGroup, PermissionOption } from '../permission-editor-types';

describe('PermissionEditor', () => {
	it('shows every rule and its effective value without editable controls in a preset', () => {
		const onModeChange = vi.fn();
		const onRuleChange = vi.fn();
		render(PermissionEditor, {
			mode: { value: 'global', options: modes },
			groups: groups(false),
			onModeChange,
			onRuleChange,
		});

		expect(screen.getAllByRole('combobox')).toHaveLength(1);
		expect((screen.getByRole('combobox', { name: 'Mode' }) as HTMLSelectElement).value).toBe('global');
		const group = within(screen.getByRole('region', { name: 'Workspace' }));
		expect(group.getByText('Chat metadata')).toBeTruthy();
		expect(group.getByText('Allow')).toBeTruthy();
		expect(group.getByText('Read chat')).toBeTruthy();
		expect(group.getByText('Deny')).toBeTruthy();
		expect(group.getByText('Executor limit')).toBeTruthy();
	});

	it('uses the provided choices, keeps lock reasons with their rule, and emits changes without saving', async () => {
		const onModeChange = vi.fn();
		const onRuleChange = vi.fn();
		render(PermissionEditor, {
			mode: { value: 'custom', options: modes },
			groups: groups(true),
			onModeChange,
			onRuleChange,
		});

		const metadata = screen.getByRole('combobox', { name: 'Chat metadata' }) as HTMLSelectElement;
		const read = screen.getByRole('combobox', { name: 'Read chat' }) as HTMLSelectElement;
		expect(metadata.value).toBe('global');
		expect(within(metadata).getByRole('option', { name: 'Global (Allow)', selected: true })).toBeTruthy();
		expect(within(metadata).queryByRole('option', { name: 'Ask' })).toBeNull();
		expect(read.value).toBe('ask');
		expect(read.disabled).toBe(true);
		const description = document.getElementById(read.getAttribute('aria-describedby') ?? '');
		expect(description?.textContent?.replace(/\s+/g, ' ').trim()).toBe('Effective: Deny Executor limit');
		await fireEvent.change(read, { target: { value: 'deny' } });
		expect(onRuleChange).not.toHaveBeenCalled();

		await fireEvent.change(metadata, { target: { value: 'deny' } });
		expect(onRuleChange).toHaveBeenCalledExactlyOnceWith('list', 'deny');
		await fireEvent.change(screen.getByRole('combobox', { name: 'Mode' }), {
			target: { value: 'off' },
		});
		expect(onModeChange).toHaveBeenCalledExactlyOnceWith('off');
	});

	it('does not emit mode or rule changes when disabled', async () => {
		const onModeChange = vi.fn();
		const onRuleChange = vi.fn();
		render(PermissionEditor, {
			mode: { value: 'custom', options: modes },
			groups: groups(true),
			disabled: true,
			onModeChange,
			onRuleChange,
		});
		const mode = screen.getByRole('combobox', { name: 'Mode' });
		const metadata = screen.getByRole('combobox', { name: 'Chat metadata' });
		expect((mode as HTMLSelectElement).disabled).toBe(true);
		expect((metadata as HTMLSelectElement).disabled).toBe(true);
		await fireEvent.change(mode, { target: { value: 'global' } });
		await fireEvent.change(metadata, { target: { value: 'deny' } });
		expect(onModeChange).not.toHaveBeenCalled();
		expect(onRuleChange).not.toHaveBeenCalled();
	});
});

const modes: PermissionOption<'global' | 'custom' | 'off'>[] = [
	{ value: 'global', label: 'Global' },
	{ value: 'custom', label: 'Custom' },
	{ value: 'off', label: 'Off' },
];

function groups(
	editable: boolean,
): PermissionEditorGroup<'list' | 'read', 'global' | 'allow' | 'ask' | 'deny'>[] {
	return [
		{
			id: 'workspace',
			label: 'Workspace',
			rows: [
				{
					id: 'list',
					label: 'Chat metadata',
					effective: 'Allow',
					selection: editable
						? {
								value: 'global',
								options: [
									{ value: 'global', label: 'Global (Allow)' },
									{ value: 'allow', label: 'Allow' },
									{ value: 'deny', label: 'Deny' },
								],
							}
						: undefined,
				},
				{
					id: 'read',
					label: 'Read chat',
					effective: 'Deny',
					selection: editable
						? {
								value: 'ask',
								options: [
									{ value: 'global', label: 'Global (Deny)' },
									{ value: 'ask', label: 'Ask' },
									{ value: 'deny', label: 'Deny' },
								],
							}
						: undefined,
					lockReason: 'Executor limit',
				},
			],
		},
	];
}
