import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { rulePatch, canRestore } from '../permission-rule-patch';
import PermissionEditor from '../PermissionEditor.svelte';
import type { PermissionEditorGroup, PermissionOption } from '../permission-editor-types';

const SelectionEditor = PermissionEditor<
	'global' | 'custom' | 'off',
	'list' | 'read',
	'global' | 'allow' | 'ask' | 'deny'
>;

describe('PermissionEditor', () => {
	it('shows every rule and its effective value without editable controls in a preset', async () => {
		const onModeChange = vi.fn();
		const onRuleChange = vi.fn();
		render(PermissionEditor, {
			mode: { value: 'global', options: modes },
			groups: groups(false),
			onModeChange,
			onRuleChange,
		});

		expect(screen.getAllByRole('combobox')).toHaveLength(1);
		expect((screen.getByRole('combobox', { name: 'Mode' }) as HTMLSelectElement).value).toBe(
			'global',
		);
		await fireEvent.click(screen.getByText('Workspace (2)'));
		const group = screen;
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

		await fireEvent.click(screen.getByText('Workspace (2)'));
		const metadata = within(screen.getByRole('group', { name: 'Chat metadata' }));
		const read = screen.getByRole('radio', { name: 'Ask', checked: true }) as HTMLInputElement;
		expect(metadata.getByRole('radio', { name: 'Global (Allow)', checked: true })).toBeTruthy();
		expect(metadata.queryByRole('radio', { name: 'Ask' })).toBeNull();
		expect(read.disabled).toBe(true);
		const description = document.getElementById(read.getAttribute('aria-describedby') ?? '');
		expect(description?.textContent?.replace(/\s+/g, ' ').trim()).toBe(
			'Effective: Deny Executor limit',
		);
		await fireEvent.change(read, { target: { value: 'deny' } });
		expect(onRuleChange).not.toHaveBeenCalled();

		await fireEvent.click(metadata.getByRole('radio', { name: 'Deny' }));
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
		await fireEvent.click(screen.getByText('Workspace (2)'));
		const metadata = screen.getByRole('radio', { name: 'Global (Allow)' });
		expect((mode as HTMLSelectElement).disabled).toBe(true);
		expect((metadata as HTMLInputElement).disabled).toBe(true);
		await fireEvent.change(mode, { target: { value: 'global' } });
		await fireEvent.change(metadata, { target: { value: 'deny' } });
		expect(onModeChange).not.toHaveBeenCalled();
		expect(onRuleChange).not.toHaveBeenCalled();
	});

	it('intersects search and saved changes and restores inheritance after filtering', async () => {
		const baselineGroups = groups(true);
		baselineGroups[0].rows[0].selection!.value = 'deny';
		const draft = groups(true);
		const onPatch = vi.fn((patch: { list?: 'global' | 'deny' }) => {
			if (patch.list) draft[0].rows[0].selection!.value = patch.list;
			void view.rerender({ groups: structuredClone(draft) });
		});
		const view = render(PermissionEditor, {
			groups: draft,
			baselineGroups,
			onPatch,
			onRuleChange: vi.fn(),
		});
		await fireEvent.click(screen.getByRole('checkbox'));
		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: 'read' } });
		expect(screen.getByText('No matching rules')).toBeTruthy();
		await fireEvent.input(search, { target: { value: 'list' } });
		const deny = screen.getByRole('button', { name: 'Deny (1)' });
		deny.focus();
		await fireEvent.click(deny);
		expect(onPatch).toHaveBeenCalledExactlyOnceWith({ list: 'deny' });
		expect(document.activeElement).toBe(search);
		expect(screen.getByRole('status').textContent).toContain('Changed 1. Skipped 0');
		await fireEvent.click(screen.getByRole('button', { name: 'Undo group change' }));
		expect(onPatch).toHaveBeenLastCalledWith({ list: 'global' });
	});

	it.each(['reset', 'conflict'])('clears undo on %s', async (reason) => {
		const updated = groups(true);
		updated[0].rows[0].selection!.value = 'deny';
		const onPatch = vi.fn(() => {
			void view.rerender({ groups: updated });
		});
		const view = render(PermissionEditor, {
			groups: groups(true),
			resetKey: 'first',
			onPatch,
			onRuleChange: vi.fn(),
		});
		await fireEvent.click(screen.getByText('Workspace (2)'));
		await fireEvent.click(screen.getByRole('button', { name: 'Deny (1)' }));
		expect(screen.getByText('Undo group change')).toBeTruthy();
		expect(screen.getByRole('status').textContent).toContain('Changed 1. Skipped 1');
		await view.rerender(reason === 'reset' ? { resetKey: 'second' } : { groups: groups(true) });
		expect(screen.queryByText('Undo group change')).toBeNull();
	});

	it('skips locked, equal and unsupported rows and rejects conflicting undo', () => {
		const rows = groups(true)[0].rows;
		expect(rulePatch(rows, 'ask')).toMatchObject({ unsupported: 1, locked: 1, skipped: 2 });
		expect(rulePatch(rows, 'global')).toMatchObject({ equal: 1, locked: 1, changed: 0 });
		const change = rulePatch(rows, 'deny');
		expect(change.patch).toEqual({ list: 'deny' });
		expect(canRestore(groups(true), change)).toBe(false);
	});

	it('keeps a user-opened group open and its radio focused while rules update', async () => {
		const draft = groups(true);
		const onRuleChange = vi.fn(
			(_rule: 'list' | 'read', value: 'global' | 'allow' | 'ask' | 'deny') => {
				draft[0].rows[0].selection!.value = value;
				void view.rerender({ groups: structuredClone(draft) });
			},
		);
		const view = render(SelectionEditor, {
			groups: draft,
			onRuleChange,
		});
		const summary = screen.getByText('Workspace (2)');
		const details = summary.closest('details')!;
		await fireEvent.click(summary);
		expect(details.open).toBe(true);
		const deny = within(screen.getByRole('group', { name: 'Chat metadata' })).getByRole('radio', {
			name: 'Deny',
		}) as HTMLInputElement;
		deny.focus();
		await fireEvent.click(deny);
		expect(onRuleChange).toHaveBeenCalledExactlyOnceWith('list', 'deny');
		expect(details.open).toBe(true);
		expect(deny.checked).toBe(true);
		expect(screen.getByRole('group', { name: 'Chat metadata' })).toBeTruthy();
		expect(document.activeElement).toBe(deny);
	});

	it('keeps filter expansion and identity reset independent of user-opened groups', async () => {
		const draft = groups(true);
		const onRuleChange = vi.fn(
			(_rule: 'list' | 'read', value: 'global' | 'allow' | 'ask' | 'deny') => {
				draft[0].rows[0].selection!.value = value;
				void view.rerender({ groups: structuredClone(draft) });
			},
		);
		const view = render(SelectionEditor, {
			groups: draft,
			resetKey: 'first',
			onRuleChange,
		});
		const summary = screen.getByText('Workspace (2)');
		const details = summary.closest('details')!;
		expect(details.open).toBe(false);
		await fireEvent.click(summary);
		expect(details.open).toBe(true);
		await fireEvent.click(
			within(screen.getByRole('group', { name: 'Chat metadata' })).getByRole('radio', {
				name: 'Deny',
			}),
		);
		expect(details.open).toBe(true);
		await view.rerender({ resetKey: 'second', groups: groups(true) });
		expect(details.open).toBe(false);
		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: 'metadata' } });
		expect(details.open).toBe(true);
		await fireEvent.input(search, { target: { value: '' } });
		expect(details.open).toBe(false);
	});

	it('prevents Enter in the rule search from submitting an enclosing form without blocking IME', () => {
		render(PermissionEditor, { groups: groups(true), onRuleChange: vi.fn() });
		const search = screen.getByRole('searchbox');
		const enter = new KeyboardEvent('keydown', {
			key: 'Enter',
			bubbles: true,
			cancelable: true,
		});
		expect(search.dispatchEvent(enter)).toBe(false);
		expect(enter.defaultPrevented).toBe(true);
		const composing = new KeyboardEvent('keydown', {
			key: 'Enter',
			bubbles: true,
			cancelable: true,
			isComposing: true,
		});
		expect(search.dispatchEvent(composing)).toBe(true);
		expect(composing.defaultPrevented).toBe(false);
		const imeConfirm = new KeyboardEvent('keydown', {
			key: 'Enter',
			bubbles: true,
			cancelable: true,
		});
		Object.defineProperty(imeConfirm, 'keyCode', { value: 229 });
		expect(search.dispatchEvent(imeConfirm)).toBe(true);
		expect(imeConfirm.defaultPrevented).toBe(false);
		const escape = new KeyboardEvent('keydown', {
			key: 'Escape',
			bubbles: true,
			cancelable: true,
		});
		expect(search.dispatchEvent(escape)).toBe(true);
	});

	it('opens the target and offers review only on requested rules', async () => {
		const onReviewRule = vi.fn();
		render(PermissionEditor, {
			groups: groups(true),
			focusRule: 'read',
			reviewRules: ['read'],
			onReviewRule,
			onRuleChange: vi.fn(),
		});
		const field = await screen.findByRole('group', { name: 'Read chat' });
		expect(document.activeElement).toBe(field);
		await fireEvent.click(screen.getByRole('button'));
		expect(onReviewRule).toHaveBeenCalledExactlyOnceWith('read');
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
