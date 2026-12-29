import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import ChatActionDialogs from '../chat/ChatActionDialogs.svelte';
import ChatTagEditor from '../chat/ChatTagEditor.svelte';
import GitRevisionInput from '../git/GitRevisionInput.svelte';
import GitVirtualCommentComposer from '../git/GitVirtualCommentComposer.svelte';
import PreambleAutomaticFilters from '../preambles/PreambleAutomaticFilters.svelte';
import SavedSearchEditorDialog from '../sidebar/search/SavedSearchEditorDialog.svelte';
import SidebarTagDialog from '../sidebar/SidebarTagDialog.svelte';

const composing = [
	['standard composition', { key: 'Enter', isComposing: true }],
	['Safari composition', { key: 'Enter', keyCode: 229 }],
] as const;

async function expectEnterWaits(
	input: HTMLElement,
	submitted: () => boolean,
	value = '發布',
): Promise<void> {
	await fireEvent.input(input, { target: { value } });
	for (const [name, event] of composing) {
		await fireEvent.keyDown(input, event);
		expect(submitted(), name).toBe(false);
	}
	await fireEvent.keyDown(input, { key: 'Enter' });
	await vi.waitFor(() => expect(submitted()).toBe(true));
}

describe('Enter while composing text', () => {
	afterEach(cleanup);

	it('does not rename a chat', async () => {
		const onConfirmRename = vi.fn();
		render(ChatActionDialogs, {
			chatDeleteConfirmation: null, onCancelDelete: vi.fn(), onConfirmDelete: vi.fn(),
			chatRenameConfirmation: { chatId: 'chat-1', currentName: 'Synthetic' },
			onCancelRename: vi.fn(), onConfirmRename, chatDetailsDialog: null, onCloseDetails: vi.fn(),
		});
		await expectEnterWaits(await screen.findByRole('textbox'), () => onConfirmRename.mock.calls.length > 0);
	});

	it('does not add a chat tag', async () => {
		const onAdd = vi.fn(() => true);
		render(ChatTagEditor, { tags: [], knownTags: [], open: true, onAdd, onRemove: vi.fn(), onClose: vi.fn() });
		await expectEnterWaits(screen.getByPlaceholderText('Type a tag...'), () => onAdd.mock.calls.length > 0);
	});

	it('does not add a sidebar tag', async () => {
		render(SidebarTagDialog, {
			tagDialog: { chatId: 'chat-1', chatTitle: 'Synthetic', baseTags: [], editingTags: [] },
			allKnownTags: [], onClose: vi.fn(), onSave: vi.fn(),
		});
		const input = await screen.findByRole<HTMLInputElement>('textbox');
		await expectEnterWaits(input, () => input.value === '', 'review');
	});

	it('does not add a preamble tag', async () => {
		const onAddTag = vi.fn(() => true);
		render(PreambleAutomaticFilters, {
			agents: [], selectedAgentIds: [], tags: [], tagMatchMode: 'any', knownTags: [], allowDirectChats: false,
			onToggleAgent: vi.fn(() => true), onAddTag, onRemoveTag: vi.fn(), onTagMatchModeChange: vi.fn(),
		});
		await expectEnterWaits(screen.getByLabelText('Add a preamble tag filter'), () => onAddTag.mock.calls.length > 0);
	});

	it('does not submit a Git comment', async () => {
		const onSubmit = vi.fn();
		render(GitVirtualCommentComposer, { body: '發布', severity: 'note', focusPending: false, onSubmit });
		await expectEnterWaits(screen.getByRole('textbox'), () => onSubmit.mock.calls.length > 0);
	});

	it('does not select a Git revision', async () => {
		const onValueChange = vi.fn();
		render(GitRevisionInput, {
			inputId: 'revision',
			value: '',
			refs: [{ name: 'main', ref: 'refs/heads/main', kind: 'local-branch', updatedAt: null }],
			isLoading: false,
			ariaLabel: 'Revision',
			placeholder: 'Revision',
			onValueChange,
			onSearchRefs: vi.fn(),
		});
		const input = screen.getByRole('combobox', { name: 'Revision' });
		await fireEvent.focus(input);
		expect(input.getAttribute('aria-activedescendant')).toBeNull();
		await fireEvent.keyDown(input, { key: 'ArrowDown', isComposing: true });
		await fireEvent.keyDown(input, { key: 'ArrowDown', keyCode: 229 });
		expect(input.getAttribute('aria-activedescendant')).toBeNull();
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		expect(input.getAttribute('aria-activedescendant')).not.toBeNull();
		await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 });
		expect(onValueChange).not.toHaveBeenCalled();
		expect(input.getAttribute('aria-activedescendant')).not.toBeNull();
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onValueChange).toHaveBeenCalledWith('main');
	});

	it('does not save a search', async () => {
		const onSave = vi.fn(async () => {});
		render(SavedSearchEditorDialog, {
			editorState: {
				mode: 'create', title: '', query: 'status:active',
				showAsSidebarPill: false, showInSidebarMenu: false, showInSearchDialog: true,
			},
			onClose: vi.fn(), onSave,
		});
		await expectEnterWaits((await screen.findAllByRole('textbox'))[0]!, () => onSave.mock.calls.length > 0);
	});
});
