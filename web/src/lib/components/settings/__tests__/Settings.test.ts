import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { makeTestGhCapability } from './gh-capability-test-context';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import {
	PullRequestReviewsStore,
	type PullRequestReviewsApi,
} from '$lib/git/pull-requests/pull-request-reviews-store.svelte';
import { NotificationsStore } from '$lib/stores/notifications.svelte';
import { makeReviewsSnapshot } from '$lib/components/pr/__tests__/pull-request-reviews-fixture';
import type { PullRequestReviewsSnapshot } from '$shared/pull-request-reviews';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { HOVER_CAPABLE_MEDIA_QUERY } from '$lib/layout/desktop-layout';

vi.mock('$lib/api/settings.js', () => ({
	beginTelegramRecipientLink: vi.fn(),
	clearTelegramBotToken: vi.fn(),
	clearTelegramRecipient: vi.fn(),
	getRemoteSettings: vi.fn(),
	resolveTelegramRecipientLink: vi.fn(),
	saveTelegramBotToken: vi.fn(),
	testGenerationModel: vi.fn(),
	updateRemoteSettings: vi.fn(),
	sendTelegramTest: vi.fn(),
	testTelegramBotToken: vi.fn(),
}));

vi.mock('$lib/api/agent-proxies', () => ({
	getAgentProxies: vi.fn(async () => ({ byAgent: {} })),
	updateAgentProxy: vi.fn(),
}));

vi.mock('$lib/api/agents.js', () => ({
	getAgentAuthStatus: vi.fn(),
	getAgentReadiness: vi.fn(),
	launchAgentAuthLogin: vi.fn(),
	getAgentAuthLoginStatus: vi.fn(),
	completeAgentAuthLogin: vi.fn(),
	getAgentCliUpdates: vi.fn(async () => ({ statuses: {}, failures: {} })),
	startAgentCliUpdate: vi.fn(),
}));

vi.mock('$lib/notifications/completion-sound.js', () => ({
	CUSTOM_COMPLETION_SOUND_ACCEPT: '.mp3,.wav,.ogg,audio/mpeg,audio/wav,audio/ogg',
	playCompletionSound: vi.fn(),
	removeCustomCompletionSound: vi.fn(),
	storeCustomCompletionSound: vi.fn(),
	unlockCompletionSound: vi.fn(),
	validateCustomCompletionSound: vi.fn(() => null),
}));

const settingsApi = await import('$lib/api/settings.js');
const proxyApi = await import('$lib/api/agent-proxies');
const providersApi = await import('$lib/api/agents.js');
const completionSound = await import('$lib/notifications/completion-sound.js');
const SettingsTestHost = (await import('./SettingsTestHost.svelte')).default;

describe('Settings', () => {
	it('persists user message alignment from Appearance across remounts', async () => {
		localStorage.clear();
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const props = { appShell, remoteSettings: new RemoteSettingsStore() };
		let rendered = render(SettingsTestHost, props);
		try {
			const alignment = screen.getByRole<HTMLSelectElement>('combobox', { name: 'User message alignment' });
			expect(alignment.value).toBe('left');
			expect(within(alignment).getAllByRole('option').map(option => option.textContent)).toEqual(['Left', 'Right']);
			await fireEvent.change(alignment, { target: { value: 'right' } });
			expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
				userMessageAlignment: 'right',
			});
			rendered.unmount();
			rendered = render(SettingsTestHost, props);
			expect(
				screen.getByRole<HTMLSelectElement>('combobox', { name: 'User message alignment' }).value,
			).toBe('right');
		} finally {
			rendered.unmount();
		}
	});

	it('persists the Appearance scrollbar setting across remounts', async () => {
		localStorage.clear();
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const props = { appShell, remoteSettings: new RemoteSettingsStore() };
		let rendered = render(SettingsTestHost, props);
		try {
			const control = screen.getByRole('switch', { name: 'Auto-hide chat scrollbar' });
			expect(control.getAttribute('aria-checked')).toBe('true');
			await fireEvent.click(control);
			expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
				autoHideChatScrollbar: false,
			});
			rendered.unmount();
			rendered = render(SettingsTestHost, props);
			expect(
				screen
					.getByRole('switch', { name: 'Auto-hide chat scrollbar' })
					.getAttribute('aria-checked'),
			).toBe('false');
		} finally {
			rendered.unmount();
		}
	});

	it('configures the composer status bar in Appearance and restores every preference', async () => {
		localStorage.clear();
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const props = { appShell, remoteSettings: new RemoteSettingsStore() };
		const controls = [
			['Project path', 'composerStatusBarProjectPath', true],
			['Git branch', 'composerStatusBarGitBranch', true],
			['Commit button with diff', 'composerStatusBarCommit', true],
			['Always show scheduled tasks button in tray', 'composerStatusBarAlwaysShowScheduledTasks', false],
		] as const;
		let rendered = render(SettingsTestHost, props);
		try {
			const section = within(screen.getByRole('region', { name: 'Composer status bar' }));
			for (const [name, key, initial] of controls) {
				const control = section.getByRole('switch', { name });
				expect(control.getAttribute('aria-checked')).toBe(String(initial));
				await fireEvent.click(control);
				expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)[key]).toBe(
					!initial,
				);
			}
			rendered.unmount();
			rendered = render(SettingsTestHost, props);
			for (const [name, , initial] of controls) {
				expect(screen.getByRole('switch', { name }).getAttribute('aria-checked')).toBe(
					String(!initial),
				);
			}
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			expect(screen.queryByRole('switch', { name: 'Show quick commit tray' })).toBeNull();
			expect(screen.queryByRole('region', { name: 'Composer status bar' })).toBeNull();
		} finally {
			rendered.unmount();
		}
	});

	it('adds mobile navigation destinations from Appearance and restores them', async () => {
		localStorage.clear();
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const props = { appShell, remoteSettings: new RemoteSettingsStore() };
		const names = ['Terminal', 'Workflows', 'Browser'];
		let rendered = render(SettingsTestHost, props);
		try {
			const section = within(screen.getByRole('region', { name: 'Mobile navigation bar' }));
			for (const name of names) {
				expect(section.getByRole('switch', { name }).getAttribute('aria-checked')).toBe('false');
			}
			await fireEvent.click(section.getByRole('switch', { name: 'Browser' }));
			await fireEvent.click(section.getByRole('switch', { name: 'Terminal' }));
			expect(
				JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!).mobileNavigationExtras,
			).toEqual(['terminal', 'browser']);
			rendered.unmount();
			rendered = render(SettingsTestHost, props);
			const restored = within(screen.getByRole('region', { name: 'Mobile navigation bar' }));
			expect(
				names.map((name) => restored.getByRole('switch', { name }).getAttribute('aria-checked')),
			).toEqual(['true', 'false', 'true']);
			await fireEvent.click(restored.getByRole('switch', { name: 'Terminal' }));
			expect(
				JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!).mobileNavigationExtras,
			).toEqual(['browser']);
		} finally {
			rendered.unmount();
		}
	});

	it('persists appearance and fonts independently of system and fixed palettes', async () => {
		localStorage.clear();
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const props = { appShell, remoteSettings: new RemoteSettingsStore() };
		let rendered = render(SettingsTestHost, props);
		try {
			let appearance = screen.getByRole<HTMLSelectElement>('combobox', { name: 'UI Style' });
			expect(appearance.value).toBe('default');
			const font = screen.getByRole('button', { name: /^Interface Font:/ });
			const mono = screen.getByRole('button', { name: /^Chat Code & Commands Font:/ });
			async function chooseFont(button: HTMLElement) {
				await fireEvent.click(button);
				const picker = within(
					await screen.findByRole('dialog', { name: / Font$/ }),
				);
				await fireEvent.click(picker.getByRole('radio', { name: 'Departure Mono' }));
				await fireEvent.click(picker.getByRole('button', { name: 'Apply' }));
			}
			const lightTheme = screen.getByRole<HTMLSelectElement>('combobox', {
				name: 'Light theme',
			}).value;
			const darkTheme = screen.getByRole<HTMLSelectElement>('combobox', {
				name: 'Dark theme',
			}).value;
			await fireEvent.change(appearance, { target: { value: 'terminal' } });
			expect(font.textContent).toContain('System UI');
			expect(mono.textContent).toContain('System monospace');
			await chooseFont(font);
			expect(mono.textContent).toContain('System monospace');
			expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
				terminalAppearance: true,
				interfaceFont: 'departure-mono',
				chatCodeFont: 'default',
				themePreference: { mode: 'system', lightThemeId: lightTheme, darkThemeId: darkTheme },
			});
			await fireEvent.click(screen.getByRole('radio', { name: 'Use one theme' }));
			await fireEvent.change(screen.getByRole('combobox', { name: 'Theme' }), {
				target: { value: 'ansi-dark' },
			});
			expect(appearance.value).toBe('terminal');
			await chooseFont(mono);
			rendered.unmount();
			rendered = render(SettingsTestHost, props);
			appearance = screen.getByRole<HTMLSelectElement>('combobox', { name: 'UI Style' });
			expect(appearance.value).toBe('terminal');
			expect(screen.getByRole('button', { name: /^Interface Font:/ }).textContent).toContain(
				'Departure Mono',
			);
			expect(
				screen.getByRole('button', { name: /^Chat Code & Commands Font:/ }).textContent,
			).toContain('Departure Mono');
			expect(screen.getByRole<HTMLSelectElement>('combobox', { name: 'Theme' }).value).toBe(
				'ansi-dark',
			);
			await fireEvent.change(appearance, { target: { value: 'default' } });
			expect(appearance.value).toBe('default');
			expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
				terminalAppearance: false,
				interfaceFont: 'departure-mono',
				chatCodeFont: 'departure-mono',
				themePreference: { mode: 'fixed', themeId: 'ansi-dark' },
			});
		} finally {
			rendered.unmount();
		}
	});

	it('stores the message format in App Behavior and restores it on remount', async () => {
		localStorage.clear();
		const appShell = createAppShellStore();
		appShell.openSettings('behavior');
		const props = { appShell, remoteSettings: new RemoteSettingsStore() };
		let rendered = render(SettingsTestHost, props);
		try {
			const format = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Message format' });
			expect(format.value).toBe('formatted');
			await fireEvent.change(format, { target: { value: 'source' } });
			expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
				composerInputMode: 'source',
			});
			rendered.unmount();
			rendered = render(SettingsTestHost, props);
			expect(
				screen.getByRole<HTMLSelectElement>('combobox', { name: 'Message format' }).value,
			).toBe('source');
		} finally {
			rendered.unmount();
		}
	});
	it('reviews a detected key in the existing endpoint editor and rejects unknown keys', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('providers');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			const input = screen.getByLabelText('Paste an API key');
			const review = screen.getByRole<HTMLButtonElement>('button', { name: 'Review provider' });
			await fireEvent.input(input, { target: { value: 'unrecognized_synthetic_key' } });
			expect(review.disabled).toBe(true);
			await fireEvent.input(input, { target: { value: ' sk-or-v1-synthetic_key ' } });
			expect(review.disabled).toBe(false);
			await fireEvent.click(review);
			const label = await screen.findByLabelText('Display name');
			expect((label as HTMLInputElement).value).toBe('OpenRouter');
			expect((screen.getByLabelText('Base URL') as HTMLInputElement).value).toBe(
				'https://openrouter.ai/api/v1',
			);
			expect((screen.getByLabelText('API key or token') as HTMLInputElement).value).toBe(
				'sk-or-v1-synthetic_key',
			);
			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
			expect((input as HTMLInputElement).value).toBe('');
		} finally {
			rendered.unmount();
		}
	});
	it('preserves an unsaved setting draft while searching', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('behavior');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			const trigger = screen.getByLabelText('Snippet trigger');
			await fireEvent.input(trigger, { target: { value: 'invalid draft' } });
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(input, { target: { value: 'theme' } });
			await fireEvent.input(input, { target: { value: '' } });
			expect((screen.getByLabelText('Snippet trigger') as HTMLInputElement).value).toBe(
				'invalid draft',
			);
		} finally {
			rendered.unmount();
		}
	});
	it('retains an invalid snippet trigger across a permissions search link', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('behavior');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			const trigger = screen.getByLabelText('Snippet trigger');
			await fireEvent.input(trigger, { target: { value: '@a' } });
			await fireEvent.blur(trigger);
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(input, { target: { value: 'list chats' } });
			await fireEvent.click(screen.getByRole('button', { name: 'List chats Permissions' }));
			expect(appShell.settingsTab).toBe('permissions');
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			const restored = screen.getByLabelText('Snippet trigger') as HTMLInputElement;
			expect(restored.value).toBe('@a');
			expect(restored.getAttribute('aria-invalid')).toBe('true');
		} finally {
			rendered.unmount();
		}
	});

	it('keeps dirty permissions mounted and restores focus after cancelling Escape', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('permissions');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			input.focus();
			appShell.setPermissionsDraftDirty(true);
			await fireEvent.keyDown(input, { key: 'Escape' });
			const prompt = await screen.findByRole('dialog', {
				name: 'Discard unsaved permission changes?',
			});
			const settings = input.closest('[role="dialog"]');
			await Promise.all(
				[settings, prompt].flatMap((dialog) =>
					(dialog?.getAnimations?.() ?? []).map((animation) => animation.finished),
				),
			);
			expect(settings?.getAttribute('data-state')).toBe('open');
			expect(prompt.isConnected).toBe(true);
			await fireEvent.click(within(prompt).getByRole('button', { name: 'Cancel' }));
			await waitFor(() => expect(document.activeElement).toBe(input));
			expect(appShell.permissionsDraftDirty).toBe(true);
			expect(appShell.settingsTab).toBe('permissions');
			expect(appShell.pendingSettingsDiscard).toBeNull();
		} finally {
			rendered.unmount();
		}
	});

	it('finds controls across tabs, opens their section, and keeps browser searches independent of server loading', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const remoteSettings = new RemoteSettingsStore();
		remoteSettings.applySnapshot(makeRemoteSettingsSnapshot());
		const refresh = vi.spyOn(remoteSettings, 'refreshInBackground').mockResolvedValue();
		const rendered = render(SettingsTestHost, { appShell, remoteSettings });
		try {
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(input, { target: { value: 'MAX width' } });
			const result = screen.getByRole('button', { name: 'Max chat width Appearance' });
			expect(refresh).not.toHaveBeenCalled();
			await fireEvent.click(result);
			expect((input as HTMLInputElement).value).toBe('');
			expect(screen.getByRole('tabpanel', { name: 'Appearance' })).toBeTruthy();
			await fireEvent.input(input, { target: { value: 'commit model' } });
			await fireEvent.click(
				screen.getByRole('button', { name: 'Commit message model Automation' }),
			);
			expect(appShell.settingsTab).toBe('automation');
			expect(refresh).toHaveBeenCalledOnce();
			await fireEvent.input(input, { target: { value: 'zzzz-no-result' } });
			expect(screen.getByRole('status').textContent).toContain('No matching settings');
			await fireEvent.click(screen.getByRole('tab', { name: 'Appearance' }));
			expect((input as HTMLInputElement).value).toBe('');
		} finally {
			rendered.unmount();
		}
	});
	it('searches permissions by rule and executor label and leaves focus to a queued target', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const openSettings = vi.spyOn(appShell, 'openSettings');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			executors: [localExecutor, remoteExecutor],
		});
		const focus = vi.spyOn(HTMLElement.prototype, 'focus');
		try {
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(input, { target: { value: 'list chats' } });
			await fireEvent.click(screen.getByRole('button', { name: 'List chats Permissions' }));
			expect(openSettings).toHaveBeenCalledWith('permissions', {
				section: 'scripts',
				ruleKey: 'list_chats',
			});
			expect(appShell.settingsTab).toBe('permissions');
			await Promise.resolve();
			expect(
				focus.mock.contexts.filter(
					(element) =>
						(element as HTMLElement).getAttribute?.('data-settings-tab') === 'permissions',
				),
			).toEqual([]);

			await fireEvent.input(input, { target: { value: 'worker' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Worker Permissions' }));
			expect(openSettings).toHaveBeenLastCalledWith('permissions', {
				section: 'executors',
				executorId: remoteExecutor.id,
			});
			expect(appShell.settingsTab).toBe('permissions');
		} finally {
			focus.mockRestore();
			openSettings.mockRestore();
			rendered.unmount();
		}
	});
	it('ignores stale search scroll frames after another tab navigation', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		const frames: FrameRequestCallback[] = [];
		const raf = vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
			frames.push(callback);
			return frames.length;
		});
		const scrollTo = vi.spyOn(Element.prototype, 'scrollTo').mockImplementation(() => undefined);
		try {
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(input, { target: { value: 'max width' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Max chat width Appearance' }));
			const searchFrames = frames.splice(0);
			expect(searchFrames.length).toBeGreaterThan(0);
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			const tabFrames = frames.splice(0);
			expect(tabFrames.length).toBeGreaterThan(0);
			for (const frame of searchFrames) frame(0);
			expect(scrollTo).not.toHaveBeenCalled();
			for (const frame of tabFrames) frame(0);
			expect(scrollTo).toHaveBeenCalledWith({ top: 0 });
		} finally {
			raf.mockRestore();
			scrollTo.mockRestore();
			rendered.unmount();
		}
	});
	it('does not focus a tab trigger after a newer navigation supersedes a search result', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		const focus = vi.spyOn(HTMLElement.prototype, 'focus');
		try {
			const input = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(input, { target: { value: 'max width' } });
			const appearanceTab = screen.getByRole('tab', { name: 'Appearance' });
			const click = fireEvent.click(
				screen.getByRole('button', { name: 'Max chat width Appearance' }),
			);
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			await click;
			expect(focus.mock.contexts).not.toContain(appearanceTab);
			expect(appShell.settingsTab).toBe('behavior');
		} finally {
			focus.mockRestore();
			rendered.unmount();
		}
	});
	it('reports recovery cleanup failures and allows retry without concurrent cleanup', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('behavior');
		const pending = Promise.withResolvers<boolean>();
		const onClearRecovery = vi.fn().mockReturnValueOnce(pending.promise).mockResolvedValue(true);
		const report = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			onClearRecovery,
		});
		try {
			const button = await screen.findByRole('button', { name: 'Clear recovery data' });
			await fireEvent.click(button);
			expect(button.hasAttribute('disabled')).toBe(true);
			pending.reject(new Error('storage unavailable'));
			await screen.findByText('Could not clear file recovery data. Try again.');
			expect(button.hasAttribute('disabled')).toBe(false);
			await fireEvent.click(button);
			await screen.findByText('Stored file drafts cleared.');
			expect(onClearRecovery).toHaveBeenCalledTimes(2);
		} finally {
			rendered.unmount();
			report.mockRestore();
		}
	});

	beforeEach(() => {
		vi.clearAllMocks();
		vi.mocked(settingsApi.getRemoteSettings).mockReturnValue(new Promise(() => {}));
		vi.mocked(providersApi.getAgentAuthStatus).mockResolvedValue({
			authenticated: false,
			canReauth: true,
			label: '',
		});
		vi.mocked(providersApi.getAgentReadiness).mockResolvedValue({});
		vi.mocked(providersApi.getAgentAuthLoginStatus).mockResolvedValue({
			state: 'idle',
			running: false,
		});
	});

	it('finds fullscreen sidebar coverage and preserves it while auto-hide disables the control', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const onLocalToggle = vi.fn();
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			onLocalToggle,
		});
		try {
			const search = screen.getByRole('searchbox', { name: 'Search settings' });
			await fireEvent.input(search, { target: { value: 'cover sidebar' } });
			await fireEvent.click(
				screen.getByRole('button', {
					name: 'Always cover chat sidebar in fullscreen Appearance',
				}),
			);
			const control = screen.getByRole('switch', {
				name: 'Always cover chat sidebar in fullscreen',
			});
			expect(control.getAttribute('aria-checked')).toBe('true');
			await fireEvent.click(control);
			expect(onLocalToggle).toHaveBeenCalledExactlyOnceWith('fullscreenCoversSidebar');
			expect(control.getAttribute('aria-checked')).toBe('false');
			const settingsKey = LOCAL_STORAGE_KEYS.localSettings;
			const saved = JSON.parse(localStorage.getItem(settingsKey) ?? '{}');
			expect(saved.fullscreenCoversSidebar).toBe(false);
			for (const chatListAutohide of [true, false]) {
				const newValue = JSON.stringify({ ...saved, chatListAutohide });
				localStorage.setItem(settingsKey, newValue);
				window.dispatchEvent(
					new StorageEvent('storage', { key: settingsKey, newValue, storageArea: localStorage }),
				);
				await waitFor(() => expect(control.hasAttribute('disabled')).toBe(chatListAutohide));
				expect(control.getAttribute('aria-checked')).toBe('false');
				if (chatListAutohide) {
					expect(screen.getByText('Disabled while sidebar auto-hide is enabled.')).toBeTruthy();
					await fireEvent.click(control);
					expect(onLocalToggle).toHaveBeenCalledOnce();
				}
			}
		} finally {
			rendered.unmount();
		}
	});

	function stubHoverCapability(canHover: boolean): void {
		vi.stubGlobal(
			'matchMedia',
			vi.fn(
				(media: string) =>
					({
						media,
						matches: media === HOVER_CAPABLE_MEDIA_QUERY && canHover,
						addEventListener: () => undefined,
						removeEventListener: () => undefined,
					}) satisfies Pick<
						MediaQueryList,
						'media' | 'matches' | 'addEventListener' | 'removeEventListener'
					>,
			),
		);
	}

	it.each([true, false])(
		'places chat sidebar auto-hide and docking under Appearance with hover %s',
		async (canHover) => {
			stubHoverCapability(canHover);
			localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
			const appShell = createAppShellStore();
			appShell.openSettings('behavior');
			const onLocalSet = vi.fn();
			const onLocalToggle = vi.fn();
			const rendered = render(SettingsTestHost, {
				appShell,
				remoteSettings: new RemoteSettingsStore(),
				onLocalSet,
				onLocalToggle,
			});
			try {
				const search = screen.getByRole('searchbox', { name: 'Search settings' });
				await fireEvent.input(search, { target: { value: 'chat sidebar' } });
				expect(
					screen.getByRole('button', { name: 'Dock chat sidebar on the right Appearance' }),
				).toBeTruthy();
				await fireEvent.click(
					screen.getByRole('button', { name: 'Auto-hide chat sidebar Appearance' }),
				);
				const autohide = screen.getByRole('switch', { name: 'Auto-hide chat sidebar' });
				const dock = screen.getByRole('switch', { name: 'Dock chat sidebar on the right' });
				expect(autohide.getAttribute('aria-checked')).toBe('false');
				expect(dock.getAttribute('aria-checked')).toBe('false');

				await fireEvent.click(autohide);
				expect(autohide.hasAttribute('disabled')).toBe(!canHover);
				expect(screen.queryByText('Requires a pointer that can hover.') !== null).toBe(!canHover);
				if (canHover) {
					expect(onLocalToggle).toHaveBeenCalledExactlyOnceWith('chatListAutohide');
					expect(autohide.getAttribute('aria-checked')).toBe('true');
				} else {
					expect(onLocalToggle).not.toHaveBeenCalled();
				}

				await fireEvent.click(dock);
				expect(onLocalSet).toHaveBeenLastCalledWith('chatListDock', 'right');
				expect(dock.getAttribute('aria-checked')).toBe('true');
				await fireEvent.click(dock);
				expect(onLocalSet).toHaveBeenLastCalledWith('chatListDock', 'left');
				expect(dock.getAttribute('aria-checked')).toBe('false');
			} finally {
				rendered.unmount();
				vi.unstubAllGlobals();
			}
		},
	);

	it('lets a client without hover turn off an enabled auto-hide', async () => {
		stubHoverCapability(false);
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ chatListAutohide: true }),
		);
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const onLocalToggle = vi.fn();
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			onLocalToggle,
		});
		try {
			const autohide = screen.getByRole('switch', { name: 'Auto-hide chat sidebar' });
			expect(autohide.getAttribute('aria-checked')).toBe('true');
			expect(screen.getByText('Requires a pointer that can hover.')).toBeTruthy();

			await fireEvent.click(autohide);
			expect(onLocalToggle).toHaveBeenCalledExactlyOnceWith('chatListAutohide');
			expect(autohide.getAttribute('aria-checked')).toBe('false');
			expect(autohide.hasAttribute('disabled')).toBe(true);
		} finally {
			rendered.unmount();
			vi.unstubAllGlobals();
			localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
		}
	});

	it('combines app and server settings while preserving their controls', async () => {
		vi.useFakeTimers({ shouldAdvanceTime: true });
		const appShell = createAppShellStore();
		appShell.openSettings('general');
		const remoteSettings = new RemoteSettingsStore();
		const refreshSpy = vi.spyOn(remoteSettings, 'refreshInBackground').mockResolvedValue();
		const onLocalSet = vi.fn();
		const onLocalToggle = vi.fn();

		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings,
			onLocalSet,
			onLocalToggle,
		});

		try {
			await waitFor(() => {
				expect(refreshSpy).toHaveBeenCalled();
			});
			expect(screen.getByRole('dialog', { name: 'Settings' })).toBeTruthy();
			expect(screen.getByRole('tablist').getAttribute('aria-orientation')).toBe('vertical');
			expect(screen.getAllByRole('tab').map((tab) => tab.getAttribute('aria-label'))).toEqual([
				'Appearance',
				'Behavior',
				'Shortcuts',
				'Providers',
				'Other Agents',
				'Authentication',
				'General',
				'Automation',
				'Notifications',
				'GitHub',
				'Executors',
				'Permissions',
				'Browser',
			]);
			expect(screen.getByRole('tab', { name: 'Providers' })).toBeTruthy();
			expect(screen.getByRole('tab', { name: 'Other Agents' })).toBeTruthy();
			expect(screen.queryByText('GitHub CLI')).toBeNull();
			expect(appShell.settingsTab).toBe('general');

			await fireEvent.click(screen.getByRole('tab', { name: 'Executors' }));
			expect(screen.getByRole('button', { name: 'Add Executor' })).toBeTruthy();
			expect(screen.getAllByRole('dialog')).toHaveLength(1);
			await fireEvent.click(screen.getByRole('button', { name: 'Add Executor' }));
			await fireEvent.input(screen.getByLabelText('Label'), {
				target: { value: 'Unsaved executor' },
			});
			await fireEvent.click(screen.getByRole('tab', { name: 'General' }));
			await fireEvent.click(screen.getByRole('tab', { name: 'Executors' }));
			await fireEvent.click(screen.getByRole('button', { name: 'Add Executor' }));
			expect((screen.getByLabelText('Label') as HTMLInputElement).value).toBe('');

			await fireEvent.click(screen.getByRole('tab', { name: 'Providers' }));
			expect(appShell.settingsTab).toBe('providers');
			expect(screen.queryByRole('heading', { name: 'Providers' })).toBeNull();
			expect(screen.getByRole('heading', { name: 'Native Providers' })).toBeTruthy();
			expect(screen.getByRole('heading', { name: 'Custom Providers' })).toBeTruthy();
			expect(screen.queryByRole('heading', { name: 'Local' })).toBeNull();
			expect(screen.queryByRole('combobox', { name: 'Executor' })).toBeNull();
			expect(screen.queryByRole('heading', { name: 'Agents' })).toBeNull();
			expect(screen.queryByRole('heading', { name: 'API Providers' })).toBeNull();
			const openAiHeading = screen.getByRole('heading', { name: 'OpenAI Providers' });
			const anthropicHeading = screen.getByRole('heading', { name: 'Anthropic Providers' });
			expect(openAiHeading).toBeTruthy();
			expect(anthropicHeading).toBeTruthy();
			expect(
				openAiHeading.compareDocumentPosition(anthropicHeading) & Node.DOCUMENT_POSITION_FOLLOWING,
			).toBeTruthy();
			expect(
				screen.getByText(
					'Use OpenAI-compatible endpoints with Codex and Direct Chat. Direct can use Chat Completions or Responses; Codex requires Responses API compatibility.',
				),
			).toBeTruthy();
			expect(
				screen.getByText(
					'Use Anthropic Messages-compatible endpoints with Claude Code and Direct Chat.',
				),
			).toBeTruthy();

			await fireEvent.click(screen.getByRole('tab', { name: 'Other Agents' }));
			expect(appShell.settingsTab).toBe('other-agents');
			expect(screen.queryByRole('heading', { name: 'Other Agents' })).toBeNull();
			expect(
				screen.getByText('These agents manage provider and authentication workflows internally.'),
			).toBeTruthy();
			const otherAgentNames = ['Amp', 'Cursor', 'Factory', 'OpenCode', 'Pi'].map((name) =>
				screen.getByText(name),
			);
			expect(
				otherAgentNames[0].compareDocumentPosition(otherAgentNames[1]) &
					Node.DOCUMENT_POSITION_FOLLOWING,
			).toBeTruthy();
			expect(
				otherAgentNames[1].compareDocumentPosition(otherAgentNames[2]) &
					Node.DOCUMENT_POSITION_FOLLOWING,
			).toBeTruthy();
			expect(
				otherAgentNames[2].compareDocumentPosition(otherAgentNames[3]) &
					Node.DOCUMENT_POSITION_FOLLOWING,
			).toBeTruthy();
			expect(
				otherAgentNames[3].compareDocumentPosition(otherAgentNames[4]) &
					Node.DOCUMENT_POSITION_FOLLOWING,
			).toBeTruthy();
			expect(screen.getByText('Pi')).toBeTruthy();
			expect(screen.getByText('pi')).toBeTruthy();

			await fireEvent.click(screen.getByRole('tab', { name: 'GitHub' }));
			expect(screen.getByText('Connected as octocat@github.com')).toBeTruthy();
			expect(screen.queryByRole('heading', { name: 'Local' })).toBeNull();
			expect(screen.queryByRole('combobox')).toBeNull();

			await fireEvent.click(screen.getByRole('tab', { name: 'Appearance' }));
			const titlebarSize = await screen.findByRole('slider', { name: 'Titlebar size adjustment' });
			expect(appShell.settingsTab).toBe('appearance');
			expect(screen.getByText('These settings are stored in your browser.')).toBeTruthy();
			expect((titlebarSize as HTMLInputElement).value).toBe('0');
			await fireEvent.input(titlebarSize, { target: { value: '6' } });
			expect(onLocalSet).toHaveBeenCalledWith('workspaceWindowTitlebarHeightDeltaPx', 6);
			expect(screen.getByText('+6 px').getAttribute('for')).toBe('local-workspace-titlebar-size');
			expect(screen.queryByRole('heading', { name: 'Local Settings' })).toBeNull();
			expect(screen.queryByRole('combobox', { name: 'Chat list position' })).toBeNull();
			expect(screen.getByText('Max chat width')).toBeTruthy();
			const thumbnailSize = screen.getByRole('combobox', {
				name: 'Inline image thumbnail size (px)',
			});
			expect((thumbnailSize as HTMLSelectElement).value).toBe('medium');
			for (const [value, label] of [
				['small', 'Small 320x180'],
				['medium', 'Medium 640x320'],
				['large', 'Large 960x480'],
				['full', 'Full'],
			]) {
				expect(within(thumbnailSize).getByRole('option', { name: label })).toBeTruthy();
				await fireEvent.change(thumbnailSize, { target: { value } });
				expect(onLocalSet).toHaveBeenCalledWith('inlineImageThumbnailSize', value);
				expect((thumbnailSize as HTMLSelectElement).value).toBe(value);
			}
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			const imageCacheSize = screen.getByRole('combobox', { name: 'Inline image cache size' });
			expect((imageCacheSize as HTMLSelectElement).value).toBe('64');
			expect(within(imageCacheSize).getAllByRole('option')).toHaveLength(7);
			for (const size of [8, 16, 32, 64, 128, 256, 512]) {
				expect(within(imageCacheSize).getByRole('option', { name: `${size} MiB` })).toBeTruthy();
				await fireEvent.change(imageCacheSize, { target: { value: String(size) } });
				expect(onLocalSet).toHaveBeenCalledWith('imageCacheSizeMiB', size);
				expect((imageCacheSize as HTMLSelectElement).value).toBe(String(size));
			}
			await fireEvent.click(screen.getByRole('tab', { name: 'Appearance' }));
			const mermaidSize = screen.getByRole('combobox', {
				name: 'Inline Mermaid thumbnail size (px)',
			});
			expect((mermaidSize as HTMLSelectElement).value).toBe('medium');
			for (const [value, label] of [
				['small', 'Small 320x180'],
				['medium', 'Medium 640x320'],
				['large', 'Large 960x480'],
				['full', 'Full'],
			]) {
				expect(within(mermaidSize).getByRole('option', { name: label })).toBeTruthy();
				await fireEvent.change(mermaidSize, { target: { value } });
				expect(onLocalSet).toHaveBeenCalledWith('inlineMermaidThumbnailSize', value);
				expect((mermaidSize as HTMLSelectElement).value).toBe(value);
			}
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			expect(screen.queryByRole('combobox', { name: 'Inactivity duration' })).toBeNull();
			const alwaysExpandCliMessages = screen.getByRole('switch', {
				name: 'Always expand CLI messages',
			});
			expect(alwaysExpandCliMessages.getAttribute('aria-checked')).toBe('false');
			expect(
				screen.getByText('Keeps collapsible CLI rows and CLI user messages expanded.'),
			).toBeTruthy();
			await fireEvent.click(alwaysExpandCliMessages);
			expect(onLocalToggle).toHaveBeenCalledWith('alwaysExpandCliMessages');
			const combineToolUses = screen.getByRole('switch', { name: 'Combine tool use messages' });
			expect(combineToolUses.getAttribute('aria-checked')).toBe('true');
			await fireEvent.click(combineToolUses);
			expect(combineToolUses.getAttribute('aria-checked')).toBe('false');
			expect(onLocalToggle).toHaveBeenCalledWith('combineToolUseMessages');
			const allowDirectChats = screen.getByRole('switch', { name: 'Allow direct chats' });
			expect(allowDirectChats.getAttribute('aria-checked')).toBe('false');
			expect(
				screen.getByText(
					'Enables chat sessions directly against configured LLM APIs. These sessions are not connected to a project and cannot read or modify your filesystem.',
				),
			).toBeTruthy();
			await fireEvent.click(allowDirectChats);
			expect(onLocalToggle).toHaveBeenCalledWith('allowDirectChats');
			await fireEvent.click(screen.getByRole('tab', { name: 'Appearance' }));
			const reduceMotion = screen.getByRole('switch', { name: 'Reduce motion' });
			const highlightActiveWindow = screen.getByRole('switch', { name: 'Highlight active window' });
			expect(highlightActiveWindow.getAttribute('aria-checked')).toBe('true');
			await fireEvent.click(highlightActiveWindow);
			expect(onLocalToggle).toHaveBeenCalledWith('highlightActiveWindow');
			expect(highlightActiveWindow.getAttribute('aria-checked')).toBe('false');
			expect(reduceMotion.getAttribute('aria-checked')).toBe('false');
			await fireEvent.click(reduceMotion);
			expect(onLocalToggle).toHaveBeenCalledWith('reduceMotion');
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			expect(screen.getByText('Hide tool calls')).toBeTruthy();
			expect(screen.getByRole('switch', { name: 'Hide all tool call types' })).toBeTruthy();
			expect(screen.getByRole('button', { name: /^Choose hidden tool calls:/ })).toBeTruthy();
			expect(screen.queryByRole('switch', { name: 'Bash' })).toBeNull();
			await fireEvent.click(screen.getByRole('tab', { name: 'Appearance' }));
			const overlayBackdropEffects = screen.getByRole('switch', {
				name: 'Dim and blur behind overlays',
			});
			expect(overlayBackdropEffects.getAttribute('aria-checked')).toBe('true');
			await fireEvent.click(overlayBackdropEffects);
			expect(onLocalToggle).toHaveBeenCalledWith('overlayBackdropEffects');
			await fireEvent.click(screen.getByRole('tab', { name: 'Behavior' }));
			expect(screen.getByText('Task completion sound')).toBeTruthy();
			const completionSoundMode = screen.getByRole('combobox', { name: 'Sound' });
			const unfocusedSound = screen.getByRole('switch', {
				name: 'Only when tab is unfocused',
			});
			expect((completionSoundMode as HTMLSelectElement).value).toBe('off');
			expect(unfocusedSound.hasAttribute('disabled')).toBe(true);
			expect(unfocusedSound.getAttribute('aria-checked')).toBe('true');
			expect(screen.getByRole('option', { name: 'Custom' }).hasAttribute('disabled')).toBe(true);
			await fireEvent.change(completionSoundMode, { target: { value: 'default' } });
			expect(onLocalSet).toHaveBeenCalledWith('completionSoundMode', 'default');
			expect(completionSound.unlockCompletionSound).toHaveBeenCalledOnce();
			expect(unfocusedSound.hasAttribute('disabled')).toBe(false);
			await fireEvent.click(unfocusedSound);
			expect(unfocusedSound.getAttribute('aria-checked')).toBe('false');
			expect(onLocalSet).toHaveBeenLastCalledWith('completionSoundVisibility', 'always');
			await fireEvent.click(unfocusedSound);
			expect(unfocusedSound.getAttribute('aria-checked')).toBe('true');
			expect(onLocalSet).toHaveBeenLastCalledWith('completionSoundVisibility', 'unfocused');
			await fireEvent.click(screen.getByRole('button', { name: 'Test sound' }));
			expect(completionSound.playCompletionSound).toHaveBeenCalledWith(
				expect.objectContaining({ mode: 'default', visibility: 'always' }),
				{ force: true },
			);
			expect(screen.getByText('File opening')).toBeTruthy();
			const textEditorPlacement = screen.getByRole('combobox', { name: 'Text editors' });
			const imageViewerPlacement = screen.getByRole('combobox', { name: 'Image viewers' });
			const markdownViewerPlacement = screen.getByRole('combobox', {
				name: 'Markdown viewers',
			});
			expect(screen.getAllByRole('option', { name: 'Same window' })).toHaveLength(3);
			expect(screen.getAllByRole('option', { name: 'New window' })).toHaveLength(3);
			expect(screen.getAllByRole('option', { name: 'Dialog' })).toHaveLength(3);
			expect((textEditorPlacement as HTMLSelectElement).value).toBe('same-window');
			expect((imageViewerPlacement as HTMLSelectElement).value).toBe('same-window');
			expect((markdownViewerPlacement as HTMLSelectElement).value).toBe('same-window');
			await fireEvent.change(textEditorPlacement, { target: { value: 'new-window' } });
			await fireEvent.change(imageViewerPlacement, { target: { value: 'new-window' } });
			await fireEvent.change(markdownViewerPlacement, { target: { value: 'dialog' } });
			expect(onLocalSet).toHaveBeenCalledWith('textEditorOpenPlacement', 'new-window');
			expect(onLocalSet).toHaveBeenCalledWith('imageViewerOpenPlacement', 'new-window');
			expect(onLocalSet).toHaveBeenCalledWith('markdownViewerOpenPlacement', 'dialog');
			await fireEvent.change(textEditorPlacement, { target: { value: 'same-window' } });
			await fireEvent.change(imageViewerPlacement, { target: { value: 'same-window' } });
			await fireEvent.change(markdownViewerPlacement, { target: { value: 'same-window' } });
			expect(onLocalSet).toHaveBeenCalledWith('textEditorOpenPlacement', 'same-window');
			expect(onLocalSet).toHaveBeenCalledWith('imageViewerOpenPlacement', 'same-window');
			expect(onLocalSet).toHaveBeenCalledWith('markdownViewerOpenPlacement', 'same-window');
			const forkPlacement = screen.getByRole('combobox', { name: 'Forked chats' });
			expect((forkPlacement as HTMLSelectElement).value).toBe('split-auto');
			expect(
				[...(forkPlacement as HTMLSelectElement).options].map((option) => option.text),
			).toEqual(['Split (auto)', 'Split right', 'Split below', 'Replace source chat']);
			await fireEvent.change(forkPlacement, { target: { value: 'replace' } });
			expect(onLocalSet).toHaveBeenCalledWith('forkOpenPlacement', 'replace');
			const swapChats = screen.getByRole('switch', {
				name: 'Swap already open chats on drag or delegated chat selection',
			});
			expect(swapChats.getAttribute('aria-checked')).toBe('true');
			await fireEvent.click(swapChats);
			expect(swapChats.getAttribute('aria-checked')).toBe('false');
			expect(screen.queryByText('Chat grouping')).toBeNull();
			expect(screen.queryByText('Combine nested paths')).toBeNull();
			expect(
				screen.queryByText(
					'Places chats from nested project folders under the outer project group. Useful for worktrees and monorepos.',
				),
			).toBeNull();
			expect(screen.queryByText('Compact')).toBeNull();
			expect(screen.queryByText('Direct (Anthropic)')).toBeNull();
			expect(screen.queryByText('Direct (Chat Completions)')).toBeNull();
			expect(screen.queryByText('Direct (Responses)')).toBeNull();
			expect(screen.queryByRole('switch', { name: 'Send by Shift+Enter' })).toBeNull();

			await fireEvent.click(screen.getByRole('tab', { name: 'Shortcuts' }));
			expect(appShell.settingsTab).toBe('shortcuts');
			expect(screen.getByText('New chat')).toBeTruthy();
			expect(screen.getByText('Delete selected chat')).toBeTruthy();
			expect(screen.getByText('Scroll up half a page')).toBeTruthy();
			expect(screen.getByText('Scroll down half a page')).toBeTruthy();
			expect(screen.getByText('Send message')).toBeTruthy();
			expect(screen.getByRole('switch', { name: 'Send by Shift+Enter' })).toBeTruthy();
			expect(screen.getByRole('switch', { name: 'Steer with Ctrl+Enter' })).toBeTruthy();
			expect(screen.getByText('/compact')).toBeTruthy();
			expect(screen.getByText('/fork [<prompt>]')).toBeTruthy();
			expect(screen.getByText('/rename <title>')).toBeTruthy();
			expect(screen.getByText('/move <top|bottom>')).toBeTruthy();
			expect(screen.getByText('/tag <add|rm> <tag> [tag...]')).toBeTruthy();
			expect(screen.getByText('/steer <prompt>')).toBeTruthy();
			expect(screen.getByText('/st <prompt>')).toBeTruthy();
			expect(screen.getByText('/snippet <short-name> [arguments]')).toBeTruthy();
			expect(screen.getByText('/s <short-name> [arguments]')).toBeTruthy();
		} finally {
			appShell.closeSettings();
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('refreshes server data once, only after a server tab opens', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const remoteSettings = new RemoteSettingsStore();
		const refreshSpy = vi.spyOn(remoteSettings, 'refreshInBackground').mockResolvedValue();
		const executorStore = new ExecutorsStore(async () => []);
		const executorRefreshSpy = vi.spyOn(executorStore, 'refresh').mockResolvedValue();
		const rendered = render(SettingsTestHost, { appShell, remoteSettings, executorStore });

		try {
			await screen.findByRole('slider', { name: 'Titlebar size adjustment' });
			await fireEvent.click(screen.getByRole('tab', { name: 'Shortcuts' }));
			expect(refreshSpy).not.toHaveBeenCalled();
			expect(executorRefreshSpy).not.toHaveBeenCalled();

			await fireEvent.click(screen.getByRole('tab', { name: 'Providers' }));
			await fireEvent.click(screen.getByRole('tab', { name: 'General' }));
			await fireEvent.click(screen.getByRole('tab', { name: 'Appearance' }));
			await fireEvent.click(screen.getByRole('tab', { name: 'Automation' }));
			expect(refreshSpy).toHaveBeenCalledOnce();
			expect(executorRefreshSpy).toHaveBeenCalledOnce();
		} finally {
			appShell.closeSettings();
			rendered.unmount();
		}
	});

	it('describes each tab with its App or Server group', () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});

		try {
			for (const name of ['Appearance', 'Behavior', 'Shortcuts']) {
				expect(screen.getByRole('tab', { name, description: 'App' })).toBeTruthy();
			}
			for (const name of [
				'Providers',
				'Other Agents',
				'General',
				'Automation',
				'Notifications',
				'GitHub',
				'Executors',
				'Permissions',
			]) {
				expect(screen.getByRole('tab', { name, description: 'Server' })).toBeTruthy();
			}
		} finally {
			appShell.closeSettings();
			rendered.unmount();
		}
	});

	it('places remote controls in General, Automation, and Notifications tabs', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('general');
		const remoteSettings = new RemoteSettingsStore();
		remoteSettings.applySnapshot(makeRemoteSettingsSnapshot());
		const rendered = render(SettingsTestHost, { appShell, remoteSettings });

		try {
			expect(screen.queryByRole('heading', { name: 'General' })).toBeNull();
			expect(screen.getByText('Pinned chats are added to')).toBeTruthy();
			expect(screen.getByText('Use custom app title')).toBeTruthy();
			expect(screen.queryByText('Automatically generate chat titles')).toBeNull();
			expect(screen.queryByText('Telegram notifications')).toBeNull();

			await fireEvent.click(screen.getByRole('tab', { name: 'Automation' }));
			expect(appShell.settingsTab).toBe('automation');
			expect(screen.queryByRole('heading', { name: 'Automation' })).toBeNull();
			expect(screen.getByText('Automatically generate chat titles')).toBeTruthy();
			expect(screen.getByText('Enable agent switch compaction')).toBeTruthy();
			expect(screen.getByText('Commit message model')).toBeTruthy();
			expect(screen.getByText('Prompt refinement model')).toBeTruthy();
			expect(screen.queryByText('Pinned chats are added to')).toBeNull();
			expect(screen.queryByText('Telegram notifications')).toBeNull();

			await fireEvent.click(screen.getByRole('tab', { name: 'Notifications' }));
			expect(appShell.settingsTab).toBe('notifications');
			expect(screen.queryByRole('heading', { name: 'Notifications' })).toBeNull();
			expect(screen.getByText('Telegram notifications')).toBeTruthy();
			expect(screen.queryByText('Automatically generate chat titles')).toBeNull();
			expect(screen.queryByText('Use custom app title')).toBeNull();
		} finally {
			appShell.closeSettings();
			rendered.unmount();
		}
	});

	it('uses tab labels without repeating them as content headings', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			for (const name of [
				'Appearance',
				'Behavior',
				'Shortcuts',
				'Other Agents',
				'General',
				'Automation',
				'Notifications',
				'GitHub',
				'Executors',
			]) {
				await fireEvent.click(screen.getByRole('tab', { name }));
				expect(screen.getByRole('tabpanel', { name })).toBeTruthy();
				expect(screen.queryByRole('heading', { name })).toBeNull();
			}
		} finally {
			appShell.closeSettings();
			rendered.unmount();
		}
	});

	it('opens the onboarding wizard from the Behavior tab', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('behavior');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
		});

		try {
			await fireEvent.click(screen.getByRole('button', { name: 'Restart setup wizard' }));

			expect(appShell.showOnboardingWizard).toBe(true);
			expect(appShell.showSettings).toBe(false);
		} finally {
			appShell.closeOnboardingWizard();
			rendered.unmount();
		}
	});

	it('reopens the saved proxy before the invalidation refresh returns', async () => {
		const original = { mode: 'custom', httpProxy: 'http://original', noProxy: '' } as const;
		const saved = { ...original, httpProxy: 'http://saved' };
		const refresh = Promise.withResolvers<Awaited<ReturnType<typeof proxyApi.getAgentProxies>>>();
		vi.mocked(proxyApi.getAgentProxies)
			.mockResolvedValueOnce({ byAgent: { claude: original } })
			.mockReturnValueOnce(refresh.promise)
			.mockResolvedValueOnce({ byAgent: { claude: saved } });
		vi.mocked(proxyApi.updateAgentProxy).mockResolvedValue({ byAgent: { claude: saved } });
		const appShell = createAppShellStore();
		appShell.openSettings('providers');
		const rendered = render(SettingsTestHost, {
			appShell, remoteSettings: new RemoteSettingsStore(), executors: [localExecutor],
		});
		try {
			await fireEvent.click(await screen.findByRole('button', { name: /Claude OAuth/ }));
			await fireEvent.click(await screen.findByText('Configure proxy (Custom)'));
			const address = await screen.findByLabelText('Proxy for HTTP destinations');
			await fireEvent.input(address, { target: { value: saved.httpProxy } });
			await fireEvent.submit(address.closest('form')!);
			await waitFor(() => expect(screen.queryByLabelText('Proxy for HTTP destinations')).toBeNull());
			expect(proxyApi.getAgentProxies).toHaveBeenCalledTimes(2);
			await fireEvent.click(screen.getByText('Configure proxy (Custom)'));
			const reopened = await screen.findByLabelText('Proxy for HTTP destinations');
			expect((reopened as HTMLInputElement).value).toBe(saved.httpProxy);
			await fireEvent.submit(reopened.closest('form')!);
			expect(proxyApi.updateAgentProxy).toHaveBeenLastCalledWith(localExecutor.id, 'claude', saved, saved);
			await waitFor(() => expect(screen.queryByLabelText('Proxy for HTTP destinations')).toBeNull());
			refresh.resolve({ byAgent: { claude: original } });
			await refresh.promise;
			await fireEvent.click(screen.getByText('Configure proxy (Custom)'));
			const latest = await screen.findByLabelText('Proxy for HTTP destinations');
			expect((latest as HTMLInputElement).value).toBe(saved.httpProxy);
		} finally {
			rendered.unmount();
		}
	});

	it('shows native authentication for every ready executor without querying offline executors', async () => {
		const offline = {
			...remoteExecutor,
			id: '33333333-3333-4333-8333-333333333333',
			label: 'Offline worker',
			availability: 'offline' as const,
		};
		const appShell = createAppShellStore();
		appShell.openSettings('providers');
		const beginLogin = vi.spyOn(ModelCatalogStore.prototype, 'beginLogin');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			executors: [localExecutor, remoteExecutor, offline],
		});
		try {
			for (const executor of [localExecutor, remoteExecutor]) {
				const section = screen.getByRole('region', { name: executor.label });
				expect(within(section).getByRole('heading', { name: executor.label })).toBeTruthy();
				await waitFor(() =>
					expect(providersApi.getAgentAuthStatus).toHaveBeenCalledWith('claude', executor.id),
				);
				expect(providersApi.getAgentAuthStatus).toHaveBeenCalledWith('codex', executor.id);
				expect(within(section).getAllByRole('button', { name: 'Sign in' })).toHaveLength(2);
			}
			expect(screen.getByText('Offline worker is unavailable.')).toBeTruthy();
			expect(providersApi.getAgentReadiness).not.toHaveBeenCalledWith(offline.id);
			expect(screen.queryByRole('combobox')).toBeNull();
			vi.mocked(providersApi.launchAgentAuthLogin).mockRejectedValueOnce(
				new Error('Synthetic login error'),
			);
			await fireEvent.click(
				within(screen.getByRole('region', { name: 'Worker' })).getAllByRole('button', {
					name: 'Sign in',
				})[0],
			);
			await waitFor(() =>
				expect(providersApi.launchAgentAuthLogin).toHaveBeenCalledWith('claude', remoteExecutor.id),
			);
			expect(beginLogin).toHaveBeenCalledExactlyOnceWith('claude');
			expect(beginLogin.mock.contexts[0]).toMatchObject({ executorId: remoteExecutor.id });
		} finally {
			beginLogin.mockRestore();
			rendered.unmount();
		}
	});

	it('rechecks native authentication when a ready executor snapshot replaces its runtime', async () => {
		const executors = [localExecutor, remoteExecutor];
		const executorStore = new ExecutorsStore(async () => executors);
		executorStore.applySnapshot(executors);
		const appShell = createAppShellStore();
		appShell.openSettings('providers');
		const auth = { authenticated: true, canReauth: true, label: 'Initial account' };
		vi.mocked(providersApi.getAgentAuthStatus).mockResolvedValue(auth);
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			executorStore,
		});
		try {
			const worker = within(screen.getByRole('region', { name: remoteExecutor.label }));
			await worker.findAllByText('Initial account');
			vi.mocked(providersApi.getAgentAuthStatus).mockResolvedValue({
				...auth,
				label: 'Replacement account',
			});
			executorStore.applySnapshot([
				localExecutor,
				{ ...remoteExecutor, instanceId: 'replacement-runtime' },
			]);
			await worker.findAllByText('Replacement account');
			expect(worker.queryByText('Initial account')).toBeNull();
		} finally {
			rendered.unmount();
		}
	});

	it('preserves an entered OAuth code when another executor changes availability', async () => {
		const executors = [localExecutor, remoteExecutor];
		const executorStore = new ExecutorsStore(async () => executors);
		executorStore.applySnapshot(executors);
		const appShell = createAppShellStore();
		appShell.openSettings('providers');
		const deviceAuth = { url: 'https://example.test/authorize', needsCode: true };
		vi.mocked(providersApi.launchAgentAuthLogin).mockResolvedValue({
			launched: true,
			alreadyRunning: false,
			sessionId: 'synthetic-login',
			deviceAuth,
		});
		const beginLogin = vi.spyOn(ModelCatalogStore.prototype, 'beginLogin');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			executorStore,
		});
		try {
			const local = within(screen.getByRole('region', { name: 'Local' }));
			const signIn = await local.findAllByRole('button', { name: 'Sign in' });
			await fireEvent.click(signIn[0]);
			expect(beginLogin).toHaveBeenCalledExactlyOnceWith('claude');
			expect(beginLogin.mock.contexts[0]).toMatchObject({ executorId: localExecutor.id });
			const input = await local.findByRole('textbox');
			await fireEvent.input(input, { target: { value: 'synthetic-oauth-code' } });
			vi.mocked(providersApi.getAgentAuthLoginStatus).mockImplementation(
				async (agentId, _sessionId, executorId) => {
					if (agentId === 'claude' && executorId === 'local') {
						return {
							state: 'running',
							running: true,
							completionPending: false,
							sessionId: 'synthetic-login',
							deviceAuth,
						};
					}
					return { state: 'idle', running: false };
				},
			);
			vi.mocked(providersApi.getAgentAuthStatus).mockClear();
			executorStore.applySnapshot([
				{ ...localExecutor },
				{ ...remoteExecutor, availability: 'offline' },
			]);
			await screen.findByText('Worker is unavailable.');
			expect((local.getByRole('textbox') as HTMLInputElement).value).toBe('synthetic-oauth-code');
			expect(providersApi.getAgentAuthStatus).not.toHaveBeenCalledWith('claude', 'local');
			expect(providersApi.getAgentAuthStatus).not.toHaveBeenCalledWith('codex', 'local');
		} finally {
			beginLogin.mockRestore();
			rendered.unmount();
		}
	});

	it('shows and refreshes GitHub status per executor independently of server settings loading', async () => {
		const remote = {
			...remoteExecutor,
			executorServices: { ...remoteExecutor.executorServices, git: true, gh: true },
		};
		const localStatus = makeTestGhCapability();
		const remoteStatus = makeTestGhCapability({
			available: false,
			authenticated: false,
			reason: 'unauthenticated',
			login: null,
			host: null,
			refresh: vi.fn(async () => {}),
		});
		const appShell = createAppShellStore();
		appShell.openSettings('github');
		const rendered = render(SettingsTestHost, {
			appShell,
			remoteSettings: new RemoteSettingsStore(),
			executors: [localExecutor, remote],
			ghCapability: { forExecutor: (id) => (id === 'local' ? localStatus : remoteStatus) },
		});
		try {
			expect(
				within(screen.getByRole('region', { name: 'Local' })).getByText(
					'Connected as octocat@github.com',
				),
			).toBeTruthy();
			const worker = within(screen.getByRole('region', { name: 'Worker' }));
			expect(worker.getByText('gh auth login')).toBeTruthy();
			await fireEvent.click(worker.getByRole('button', { name: 'Refresh GitHub CLI status' }));
			expect(remoteStatus.refresh).toHaveBeenCalledOnce();
			expect(screen.queryByRole('combobox')).toBeNull();
		} finally {
			rendered.unmount();
		}
	});
	it('finds repositories through search and updates the shared repository settings', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('appearance');
		const reviews = new PullRequestReviewsStore();
		const snapshot = makeReviewsSnapshot();
		reviews.apply(snapshot);
		const update = vi.spyOn(reviews, 'update').mockImplementation(async (id, input) => {
			reviews.apply({
				...snapshot,
				revision: 2,
				repositories: [{ ...snapshot.repositories[0], ...input }],
			});
		});
		const rendered = render(SettingsTestHost, {
			appShell,
			reviews,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			await fireEvent.input(screen.getByRole('searchbox', { name: 'Search settings' }), {
				target: { value: 'repositories' },
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Repositories GitHub' }));
			await screen.findByText('acme/app');
			expect(screen.getByRole('heading', { name: 'Recent reviews' })).toBeTruthy();
			const toggle = screen.getByRole('switch', { name: 'Review acme/app automatically' });
			await fireEvent.click(toggle);
			await waitFor(() =>
				expect(update).toHaveBeenCalledWith('repository', {
					target: snapshot.repositories[0].target,
					settings: {
						...snapshot.repositories[0].settings,
						autoReview: !snapshot.repositories[0].settings.autoReview,
					},
				}),
			);
			expect(toggle.getAttribute('aria-checked')).toBe(
				String(reviews.repositories[0].settings.autoReview),
			);
		} finally {
			rendered.unmount();
		}
	});

	it('shows repository loading and read failures, then retries without a false empty state', async () => {
		const pending = Promise.withResolvers<PullRequestReviewsSnapshot>();
		const api = {
			get: vi.fn(() => pending.promise),
			connect: vi.fn(),
			update: vi.fn(),
			remove: vi.fn(),
			scan: vi.fn(),
			review: vi.fn(),
			stop: vi.fn(),
			post: vi.fn(),
			abandon: vi.fn(),
		} satisfies PullRequestReviewsApi;
		const reviews = new PullRequestReviewsStore(api);
		const appShell = createAppShellStore();
		appShell.openSettings('github');
		const rendered = render(SettingsTestHost, {
			appShell,
			reviews,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			await screen.findByText('Loading...', { exact: true });
			expect(screen.queryByText('No repositories connected.')).toBeNull();
			pending.reject(new Error('Repository settings are unavailable.'));
			await screen.findByText('Repository settings are unavailable.');
			api.get.mockResolvedValueOnce(makeReviewsSnapshot());
			await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
			await screen.findByText('acme/app');
			expect(api.get).toHaveBeenCalledTimes(2);
		} finally {
			rendered.unmount();
		}
	});

	it('opens the exact review chat and closes settings only after navigation succeeds', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('github');
		const reviews = new PullRequestReviewsStore();
		const snapshot = makeReviewsSnapshot();
		reviews.apply({
			...snapshot,
			recentRuns: [{ ...snapshot.recentRuns[0], chatId: 'review-chat', chatAvailable: true }],
		});
		const workspace = {
			showChatInCurrentWindow: vi
				.fn()
				.mockRejectedValueOnce(new Error('Chat could not be opened.'))
				.mockResolvedValueOnce('chat-view:review'),
		};
		const notifications = new NotificationsStore();
		const rendered = render(SettingsTestHost, {
			appShell,
			reviews,
			workspace,
			notifications,
			remoteSettings: new RemoteSettingsStore(),
		});
		try {
			await fireEvent.click(await screen.findByRole('button', { name: 'Open chat' }));
			await waitFor(() =>
				expect(notifications.items[0]?.message).toBe('Chat could not be opened.'),
			);
			expect(appShell.showSettings).toBe(true);
			await fireEvent.click(screen.getByRole('button', { name: 'Open chat' }));
			await waitFor(() => expect(appShell.showSettings).toBe(false));
			expect(workspace.showChatInCurrentWindow).toHaveBeenLastCalledWith('review-chat');
		} finally {
			rendered.unmount();
		}
	});
});
