import { describe, it, expect, vi } from 'vitest';
import { AppShellStore } from '../app-shell.svelte';

describe('AppShellStore', () => {
	it('cancels a schedule link when keeping executor edits and allows the same link again', () => {
		const store = new AppShellStore();
		store.openSettings('executors');
		store.setPermissionsDraftDirty(true);
		const cancel = vi.fn();
		store.openScheduledPrompts('daily', cancel);
		store.cancelSettingsDiscard(store.pendingSettingsDiscard!.id);
		expect(cancel).toHaveBeenCalledOnce();
		expect(store.showSettings).toBe(true);
		store.openScheduledPrompts('daily', cancel);
		store.confirmSettingsDiscard(store.pendingSettingsDiscard!.id);
		expect(store.scheduledPromptFocusId).toBe('daily');
		expect(cancel).toHaveBeenCalledOnce();
	});

	it('keeps scheduled prompt drafts mounted while editing snippets and restores focus on return', async () => {
		const store = new AppShellStore();
		store.openScheduledPrompts();
		const returnFocus = vi.fn();
		store.openSnippetsOverScheduledPrompts(returnFocus);
		expect(store.showScheduledPrompts).toBe(true);
		expect(store.showSnippets).toBe(true);
		store.closeSnippets();
		await Promise.resolve();
		expect(store.showScheduledPrompts).toBe(true);
		expect(returnFocus).toHaveBeenCalledOnce();
	});
	describe('new chat dialog', () => {
		it('starts with dialog closed', () => {
			const store = new AppShellStore();
			expect(store.newChatDialogOpen).toBe(false);
			expect(store.newChatDialogSeed).toBeNull();
		});

		it('opens dialog with seed and fires callbacks', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			store.onNewChatDialogSeed(cb);

			store.openNewChatDialog({ prefill: 'hello' });

			expect(store.newChatDialogOpen).toBe(true);
			expect(store.newChatDialogSeed?.prefill).toBe('hello');
			expect(cb).toHaveBeenCalledTimes(1);
		});

		it('opens dialog without seed', () => {
			const store = new AppShellStore();

			store.openNewChatDialog();

			expect(store.newChatDialogOpen).toBe(true);
			expect(store.newChatDialogSeed).toBeNull();
		});

		it('closes dialog', () => {
			const store = new AppShellStore();
			store.openNewChatDialog();

			store.closeNewChatDialog();

			expect(store.newChatDialogOpen).toBe(false);
		});

		it('fires callback on each open', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			store.onNewChatDialogSeed(cb);

			store.openNewChatDialog();
			store.closeNewChatDialog();
			store.openNewChatDialog({ prefill: 'second' });

			expect(cb).toHaveBeenCalledTimes(2);
			expect(store.newChatDialogSeed?.prefill).toBe('second');
		});

		it('replaces previous seed on re-open', () => {
			const store = new AppShellStore();

			store.openNewChatDialog({ prefill: 'first' });
			expect(store.newChatDialogSeed?.prefill).toBe('first');

			store.openNewChatDialog({ prefill: 'second' });
			expect(store.newChatDialogSeed?.prefill).toBe('second');
		});
	});

	describe('callback registration', () => {
		it('requestNewChat fires registered callbacks', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			store.onNewChatRequested(cb);

			store.requestNewChat();
			expect(cb).toHaveBeenCalledTimes(1);

			store.requestNewChat();
			expect(cb).toHaveBeenCalledTimes(2);
		});

		it('unsubscribe removes callback', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			const unsub = store.onNewChatRequested(cb);

			store.requestNewChat();
			expect(cb).toHaveBeenCalledTimes(1);

			unsub();
			store.requestNewChat();
			expect(cb).toHaveBeenCalledTimes(1);
		});

		it('requestSidebarRecenterToSelected fires callbacks', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			store.onSidebarRecenterRequested(cb);

			store.requestSidebarRecenterToSelected();
			expect(cb).toHaveBeenCalledTimes(1);
		});

		it('supersedes the drawer selection when an ordinary composer focus request arrives', () => {
			const store = new AppShellStore();
			expect(store.composerFocusRequest.id).toBe(0);
			const drawerSelection = { chatId: 'selected-chat', userInteractionGeneration: 3 };
			store.requestComposerFocus(drawerSelection);
			expect(store.composerFocusRequest).toEqual({ id: 1, drawerSelection });
			store.requestComposerFocus();
			expect(store.composerFocusRequest).toEqual({ id: 2, drawerSelection: undefined });
		});

		it('requestRenameSelectedChat fires callbacks', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			store.onRenameSelectedChatRequested(cb);

			store.requestRenameSelectedChat();
			expect(cb).toHaveBeenCalledTimes(1);
		});

		it('requestRenameRun passes the run id to callbacks and honours unsubscribe', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			const unsub = store.onRenameRunRequested(cb);

			store.requestRenameRun('run-1');
			expect(cb).toHaveBeenCalledExactlyOnceWith('run-1');

			unsub();
			store.requestRenameRun('run-1');
			expect(cb).toHaveBeenCalledTimes(1);
		});

		it('requestDeleteSelectedChat fires callbacks', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			store.onDeleteSelectedChatRequested(cb);

			store.requestDeleteSelectedChat();
			expect(cb).toHaveBeenCalledTimes(1);
		});

		it('requestDeleteSelectedChat unsubscribe removes callback', () => {
			const store = new AppShellStore();
			const cb = vi.fn();
			const unsub = store.onDeleteSelectedChatRequested(cb);

			store.requestDeleteSelectedChat();
			expect(cb).toHaveBeenCalledTimes(1);

			unsub();
			store.requestDeleteSelectedChat();
			expect(cb).toHaveBeenCalledTimes(1);
		});
	});

	describe('settings tabs', () => {
		it('defaults unknown sections to appearance', () => {
			const store = new AppShellStore();

			store.openSettings('display');
			expect(store.settingsTab).toBe('appearance');

			store.openSettings('shortcuts');
			expect(store.settingsTab).toBe('shortcuts');

			store.openSettings('general');
			expect(store.settingsTab).toBe('general');

			store.setSettingsTab('other-agents');
			expect(store.settingsTab).toBe('other-agents');

			store.setSettingsTab('automation');
			expect(store.settingsTab).toBe('automation');

			store.setSettingsTab('notifications');
			expect(store.settingsTab).toBe('notifications');
		});

		it('opens app and server tabs in one settings dialog', () => {
			const store = new AppShellStore();
			store.openSettings('github');
			expect(store.showSettings).toBe(true);
			expect(store.settingsTab).toBe('github');
			store.setSettingsTab('shortcuts');
			expect(store.settingsTab).toBe('shortcuts');
			store.openSettings();
			expect(store.settingsTab).toBe('appearance');
			store.closeSettings();
			expect(store.showSettings).toBe(false);
		});

		it('queues one-shot permission targets scoped to settings', () => {
			const store = new AppShellStore();
			expect(store.permissionTarget).toBeNull();
			store.openSettings('executors', { section: 'executors', executorId: 'local' });
			expect(store.showSettings).toBe(true);
			expect(store.settingsTab).toBe('executors');
			const first = store.permissionTarget;
			expect(first).toMatchObject({ section: 'executors', executorId: 'local' });
			expect(first?.token).toBeTypeOf('number');

			store.openSettings('executors', { section: 'scripts', ruleKey: 'read_chats' });
			const second = store.permissionTarget;
			expect(second).toMatchObject({ section: 'scripts', ruleKey: 'read_chats' });
			expect(second?.token).not.toBe(first?.token);

			store.consumePermissionTarget(first!.token);
			expect(store.permissionTarget).toBe(second);

			store.consumePermissionTarget(second!.token);
			expect(store.permissionTarget).toBeNull();

			store.openSettings('executors', { section: 'defaults' });
			expect(store.permissionTarget).not.toBeNull();
			store.setSettingsTab('executors');
			expect(store.permissionTarget).toBeNull();

			store.openSettings('executors', { section: 'defaults' });
			store.closeSettings();
			expect(store.showSettings).toBe(false);
			expect(store.permissionTarget).toBeNull();

			store.openSettings('executors', { section: 'defaults' });
			store.openSnippets();
			expect(store.permissionTarget).toBeNull();

			store.openSettings('executors', { section: 'defaults' });
			store.openSettings('general');
			expect(store.permissionTarget).toBeNull();

			store.openSettings('executors');
			expect(store.settingsTab).toBe('executors');
			expect(store.permissionTarget).toBeNull();
		});

		it('guards dirty permission exits and target changes', () => {
			const store = new AppShellStore();
			store.openSettings('executors', { section: 'scripts' });
			store.setPermissionsDraftDirty(true);
			store.closeSettings();
			expect(store.showSettings).toBe(true);
			expect(store.pendingSettingsDiscard).not.toBeNull();
			const closeId = store.pendingSettingsDiscard!.id;
			store.cancelSettingsDiscard(closeId);
			expect(store.showSettings).toBe(true);
			expect(store.pendingSettingsDiscard).toBeNull();

			store.openSettings('executors', { section: 'scripts', ruleKey: 'read_chats' });
			expect(store.pendingSettingsDiscard).not.toBeNull();
			store.cancelSettingsDiscard(store.pendingSettingsDiscard!.id);
			expect(store.permissionTarget?.ruleKey).toBeUndefined();

			store.setSettingsTab('general');
			expect(store.settingsTab).toBe('executors');
			expect(store.pendingSettingsDiscard).not.toBeNull();
			store.confirmSettingsDiscard(store.pendingSettingsDiscard!.id);
			expect(store.settingsTab).toBe('general');

			store.openSettings('executors');
			store.setPermissionsDraftDirty(true);
			store.openSnippets();
			expect(store.showSnippets).toBe(false);
			expect(store.showSettings).toBe(true);
			store.confirmSettingsDiscard(store.pendingSettingsDiscard!.id);
			expect(store.showSnippets).toBe(true);
			expect(store.showSettings).toBe(false);

			store.openSettings('executors');
			store.setPermissionsDraftDirty(true);
			store.openPreambles();
			expect(store.pendingSettingsDiscard).not.toBeNull();
			store.setPermissionsDraftDirty(false);
			expect(store.pendingSettingsDiscard).toBeNull();
			expect(store.showPreambles).toBe(false);
			store.openPreambles();
			expect(store.showPreambles).toBe(true);
			expect(store.showSettings).toBe(false);
		});

		it.each([
			'openScheduledPrompts',
			'openOnboardingWizard',
			'openPreambles',
			'openSnippets',
		] as const)('%s closes settings', (open) => {
			const store = new AppShellStore();
			store.openSettings();
			store[open]();
			expect(store.showSettings).toBe(false);
			store.openSettings();
			expect(store.showScheduledPrompts).toBe(false);
			expect(store.showOnboardingWizard).toBe(false);
			expect(store.showPreambles).toBe(false);
			expect(store.showSnippets).toBe(false);
		});
	});

	it('keeps the standalone editor through nested dialogs and dismisses only the current request', async () => {
		const store = new AppShellStore();
		const request = { kind: 'create', initialExistingChatId: 'chat-a' } as const;
		const restore = vi.fn();
		store.openScheduledPromptEditor(request, restore);
		expect(store.showScheduledPrompts).toBe(false);
		store.openSnippetsOverScheduledPrompts();
		store.closeSnippets();
		store.openPreamblesOverScheduledPrompts();
		store.closePreambles();
		expect(store.scheduledPromptEditor).toBe(request);
		const next = { ...request };
		store.openScheduledPromptEditor(next, restore);
		store.closeScheduledPromptEditor(request);
		expect(store.scheduledPromptEditor).toBe(next);
		store.closeScheduledPromptEditor(next);
		await Promise.resolve();
		expect(restore).toHaveBeenCalledOnce();
		expect(store.scheduledPromptEditor).toBeNull();
	});

	describe('scheduled prompts dialog', () => {
		it('opens independently and closes settings', () => {
			const store = new AppShellStore();
			store.openSettings('general');

			store.openScheduledPrompts();

			expect(store.showScheduledPrompts).toBe(true);
			expect(store.showSettings).toBe(false);

			store.openSettings();
			expect(store.showScheduledPrompts).toBe(false);
			expect(store.showSettings).toBe(true);
		});

		it('closes without changing settings tab state', () => {
			const store = new AppShellStore();
			store.setSettingsTab('general');
			store.openScheduledPrompts();

			store.closeScheduledPrompts();

			expect(store.showScheduledPrompts).toBe(false);
			expect(store.settingsTab).toBe('general');
		});
	});

	describe('snippets dialog', () => {
		it('opens exclusively and returns focus after a user close', async () => {
			const store = new AppShellStore();
			const returnFocus = vi.fn();
			store.openSettings('general');

			store.openSnippets(returnFocus);

			expect(store.showSnippets).toBe(true);
			expect(store.showSettings).toBe(false);
			expect(store.showScheduledPrompts).toBe(false);

			store.closeSnippets();
			expect(store.showSnippets).toBe(false);
			expect(returnFocus).not.toHaveBeenCalled();
			await Promise.resolve();
			expect(returnFocus).toHaveBeenCalledTimes(1);
		});

		it('dismisses without restoring focus when another shell dialog opens', async () => {
			const store = new AppShellStore();
			const returnFocus = vi.fn();
			store.openSnippets(returnFocus);

			store.openScheduledPrompts();
			await Promise.resolve();

			expect(store.showSnippets).toBe(false);
			expect(store.showScheduledPrompts).toBe(true);
			expect(returnFocus).not.toHaveBeenCalled();
		});
	});

	describe('onboarding wizard dialog', () => {
		it('opens exclusively and closes other shell dialogs', async () => {
			const store = new AppShellStore();
			const returnFocus = vi.fn();
			store.openSettings('general');
			store.openSnippets(returnFocus);

			store.openOnboardingWizard();
			await Promise.resolve();

			expect(store.showOnboardingWizard).toBe(true);
			expect(store.showSettings).toBe(false);
			expect(store.showScheduledPrompts).toBe(false);
			expect(store.showSnippets).toBe(false);
			expect(returnFocus).not.toHaveBeenCalled();
		});

		it('closes when settings open', () => {
			const store = new AppShellStore();
			store.openOnboardingWizard();

			store.openSettings();

			expect(store.showOnboardingWizard).toBe(false);
			expect(store.showSettings).toBe(true);
		});

		it('closes when scheduled prompts or snippets open', () => {
			const store = new AppShellStore();
			store.openOnboardingWizard();

			store.openScheduledPrompts();

			expect(store.showOnboardingWizard).toBe(false);
			expect(store.showScheduledPrompts).toBe(true);

			store.openOnboardingWizard();
			store.openSnippets();

			expect(store.showOnboardingWizard).toBe(false);
			expect(store.showSnippets).toBe(true);
		});

		it('closes without touching settings tab state', () => {
			const store = new AppShellStore();
			store.setSettingsTab('general');
			store.openOnboardingWizard();

			store.closeOnboardingWizard();

			expect(store.showOnboardingWizard).toBe(false);
			expect(store.settingsTab).toBe('general');
		});
	});

	describe('preambles dialog', () => {
		it('opens exclusively with the other shell dialogs', () => {
			const store = new AppShellStore();
			store.openSettings('general');

			store.openPreambles();

			expect(store.showPreambles).toBe(true);
			expect(store.showOnboardingWizard).toBe(false);
			expect(store.showSettings).toBe(false);
			expect(store.showScheduledPrompts).toBe(false);
			expect(store.showSnippets).toBe(false);

			store.openSnippets();
			expect(store.showPreambles).toBe(false);
			expect(store.showSnippets).toBe(true);

			store.openOnboardingWizard();
			store.openPreambles();
			expect(store.showOnboardingWizard).toBe(false);
			expect(store.showPreambles).toBe(true);

			store.openScheduledPrompts();
			expect(store.showPreambles).toBe(false);
			expect(store.showScheduledPrompts).toBe(true);
		});

		it('closes without changing settings tab state', () => {
			const store = new AppShellStore();
			store.setSettingsTab('general');
			store.openPreambles();

			store.closePreambles();

			expect(store.showPreambles).toBe(false);
			expect(store.settingsTab).toBe('general');
		});

		it('restores the captured opener after catalog management closes', async () => {
			const store = new AppShellStore();
			const restore = vi.fn();
			store.openPreambles(restore);

			store.closePreambles();
			await Promise.resolve();

			expect(restore).toHaveBeenCalledOnce();
		});

		it('keeps the scheduled editor mounted during nested catalog management', async () => {
			const store = new AppShellStore();
			const restore = vi.fn();
			store.openScheduledPrompts();

			store.openPreamblesOverScheduledPrompts(restore);

			expect(store.showScheduledPrompts).toBe(true);
			expect(store.showPreambles).toBe(true);
			store.closePreambles();
			await Promise.resolve();
			expect(store.showScheduledPrompts).toBe(true);
			expect(restore).toHaveBeenCalledOnce();
		});

		it('captures both chat and transcript view for selection editing', () => {
			const store = new AppShellStore();
			store.openChatPreambleSelection('1783725900000200', '12345678-1234-4123-8123-123456789abc');
			expect(store.chatPreambleSelectionTarget).toEqual({
				chatId: '1783725900000200',
				transcriptViewId: '12345678-1234-4123-8123-123456789abc',
			});
		});
	});
});
