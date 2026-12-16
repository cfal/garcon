import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	beginTelegramRecipientLink,
	clearTelegramBotToken,
	resolveTelegramRecipientLink,
	saveTelegramBotToken,
	sendTelegramTest,
	testGenerationModel,
	updateRemoteSettings,
} from '$lib/api/settings.js';
import { ApiError } from '$lib/api/client.js';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import RemoteSettingsSectionTestHost from './RemoteSettingsSectionTestHost.svelte';
import { setTestRemoteSettingsStore } from './remote-settings-test-context';
import { generationModelTestConfigurationKey } from '$shared/generation-test-contracts';
import {
	DEFAULT_COMMIT_MESSAGE_PROMPT,
	DEFAULT_PROMPT_REFINEMENT_PROMPT,
	GENERATION_PROMPT_TEMPLATE_MAX_LENGTH,
} from '$shared/generation-prompts';
import { DEFAULT_TICKET_CHAT_PROMPT, TICKET_CHAT_TOKENS } from '$shared/ticket-chat';
import {
	makeRemoteSettingsSnapshot,
	mockRemoteSettingsUpdate,
} from '$lib/stores/__tests__/remote-settings-snapshot-fixture';

vi.mock('$lib/api/settings.js', () => ({
	beginTelegramRecipientLink: vi.fn(),
	clearTelegramBotToken: vi.fn(),
	clearTelegramRecipient: vi.fn(),
	getRemoteSettings: vi.fn(),
	resolveTelegramRecipientLink: vi.fn(),
	saveTelegramBotToken: vi.fn(),
	sendTelegramTest: vi.fn(),
	testTelegramBotToken: vi.fn(),
	testGenerationModel: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

describe('remote settings sections', () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it.each(['ready', 'offline'] as const)('identifies a %s generation executor beside the model field', (availability) => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({
			ui: { chatTitle: { enabled: true, executorId: remoteExecutor.id, model: 'opus' } },
		}));
		setTestRemoteSettingsStore(store);
		render(RemoteSettingsSectionTestHost, { executors: [localExecutor, { ...remoteExecutor, availability }] });
		expect(screen.getByText(availability === 'ready' ? remoteExecutor.label : new RegExp(`${remoteExecutor.label} \\(.+\\)`)).getAttribute('role')).toBe('status');
	});

	it('waits for executor discovery before naming a saved remote target', () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({
			ui: { chatTitle: { enabled: true, executorId: remoteExecutor.id, model: 'opus' } },
		}));
		setTestRemoteSettingsStore(store);
		render(RemoteSettingsSectionTestHost, { executors: null });
		const field = within(screen.getByRole('group', { name: 'Title model' }));
		expect(field.queryByText(remoteExecutor.id)).toBeNull();
		expect(field.getByRole('button', {
			name: 'Claude Opus', description: 'Claude / Claude OAuth / Opus / Default',
		})).toBeTruthy();
		expect(field.getByText('Remote executor').getAttribute('role')).toBe('status');
		expect(field.getByRole('button', { name: 'Auto (Local)' }).getAttribute('aria-pressed')).toBe('false');
	});

	it.each(['not-a-executor', '', '22222222-2222-4222-8222-222222222222'])(
		'shows an unavailable saved generator and requires explicit Auto repair (%s)',
		async (executorId) => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(
				makeRemoteSettingsSnapshot({
					ui: { chatTitle: { executorId, enabled: true } },
					uiEffective: {},
				}),
			);
			setTestRemoteSettingsStore(store);
			mockRemoteSettingsUpdate(store);
			render(RemoteSettingsSectionTestHost);
			expect(screen.getByText(/Unavailable executor/)).toBeTruthy();
			const auto = screen.getAllByRole('button', { name: 'Auto (Local)' })[0];
			expect(auto.getAttribute('aria-pressed')).toBe('false');
			expect(updateRemoteSettings).not.toHaveBeenCalled();
			await fireEvent.click(auto);
			await waitFor(() =>
				expect(updateRemoteSettings).toHaveBeenCalledWith({ ui: { chatTitle: { enabled: true } } }),
			);
			await waitFor(() => expect(screen.queryByText(/Unavailable executor/)).toBeNull());
		},
	);

	it.each([
		['chatTitle', 'Automatically generate chat titles'],
		['agentSwitchCompaction', 'Enable agent switch compaction'],
	] as const)(
		'repairs a disabled unavailable %s selection without enabling it',
		async (settingsKey, label) => {
			const store = new RemoteSettingsStore();
			const preferences = settingsKey === 'chatTitle' ? { enabled: false } : {};
			store.applySnapshot(
				makeRemoteSettingsSnapshot({
					ui: {
						[settingsKey]: {
							...preferences,
							executorId: '22222222-2222-4222-8222-222222222222',
							model: 'synthetic-model',
						},
					},
					uiEffective: {},
				}),
			);
			setTestRemoteSettingsStore(store);
			mockRemoteSettingsUpdate(store);
			render(RemoteSettingsSectionTestHost);
			const toggle = screen.getByRole('switch', { name: label });
			expect(toggle.getAttribute('aria-checked')).toBe('false');
			const card = within(toggle.parentElement!.parentElement!);
			expect(card.getByText(/Unavailable executor/)).toBeTruthy();
			await fireEvent.click(card.getByRole('button', { name: 'Auto (Local)' }));
			await waitFor(() =>
				expect(updateRemoteSettings).toHaveBeenCalledWith({ ui: { [settingsKey]: preferences } }),
			);
			if (settingsKey === 'chatTitle') {
				await waitFor(() => expect(card.getByRole('button', { name: 'Auto (Local)' }).getAttribute('aria-pressed')).toBe('true'));
				expect(card.getByText(/also suggests worktree and branch names/)).toBeTruthy();
			} else {
				await waitFor(() => expect(card.queryByRole('button', { name: 'Auto (Local)' })).toBeNull());
			}
			expect(toggle.getAttribute('aria-checked')).toBe('false');
		},
	);

	it('enables transcript search through the remote feature patch', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost);

		const toggle = screen.getByRole('switch', { name: 'Transcript search' });
		expect(toggle.getAttribute('aria-checked')).toBe('false');
		await fireEvent.click(toggle);

		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				features: { transcriptSearch: { enabled: true } },
			});
			expect(store.snapshot?.features.transcriptSearch.enabled).toBe(true);
		});
	});

	it('shows the hidden bash commands card only after remote settings load', async () => {
		const store = new RemoteSettingsStore();
		setTestRemoteSettingsStore(store);
		render(RemoteSettingsSectionTestHost);

		expect(screen.queryByText('Hide bash commands')).toBeNull();
		store.applySnapshot(makeRemoteSettingsSnapshot());

		expect(await screen.findByText('Hide bash commands')).toBeTruthy();
		expect(screen.getByLabelText('Command pattern')).toBeTruthy();
	});

	it('preserves chat ID discovery across master switch changes without enabling scripts', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost);

		const parent = screen.getByRole('switch', { name: 'Enable agent commands' });
		expect(parent.getAttribute('aria-checked')).toBe('true');
		expect(screen.getByText(/Controls chat ID auto-discovery, Garcon Script and agent ticket changes/)).toBeTruthy();
		expect(
			screen.getByRole('link', { name: 'Learn more in Garcon Skills' }).getAttribute('href'),
		).toBe('https://github.com/cfal/garcon-skills');
		expect(screen.getByRole('switch', { name: 'Enable chat ID auto-discovery' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('switch', { name: 'Enable chat ID auto-discovery' }));

		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				features: { agentCommands: { chatIdDiscovery: false } },
			});
			expect(store.snapshot?.features.agentCommands.chatIdDiscovery).toBe(false);
		});

		await fireEvent.click(parent);
		await waitFor(() => {
			expect(store.snapshot?.features.agentCommands.enabled).toBe(false);
			expect(screen.queryByRole('switch', { name: 'Enable chat ID auto-discovery' })).toBeNull();
		});
		expect(store.snapshot?.features.agentCommands.chatIdDiscovery).toBe(false);

		await fireEvent.click(parent);
		await waitFor(() => {
			expect(store.snapshot?.features.agentCommands).toEqual({ enabled: true, chatIdDiscovery: false, tickets: true });
			expect(
				screen.getByRole('switch', { name: 'Enable chat ID auto-discovery' }).getAttribute('aria-checked'),
			).toBe('false');
		});
	});

	it('restores chat ID discovery when saving fails', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		vi.mocked(updateRemoteSettings).mockRejectedValueOnce(new Error('Settings are unavailable.'));
		render(RemoteSettingsSectionTestHost);

		const toggle = screen.getByRole('switch', { name: 'Enable chat ID auto-discovery' });
		await fireEvent.click(toggle);

		expect((await screen.findByRole('alert')).textContent).toContain('Settings are unavailable.');
		expect(toggle.getAttribute('aria-checked')).toBe('true');
		expect(store.snapshot?.features.agentCommands.chatIdDiscovery).toBe(true);
	});

	it.each([false, true])('shows only the applicable chat ID control with configured policy %s', (configured) => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({
			features: {
				transcriptSearch: { enabled: false },
				agentCommands: { enabled: true, chatIdDiscovery: true, tickets: true, scriptPolicyConfigured: configured },
			},
		}));
		setTestRemoteSettingsStore(store);
		render(RemoteSettingsSectionTestHost);
		const discovery = screen.queryByRole('switch', { name: 'Enable chat ID auto-discovery' });
		expect(discovery === null).toBe(configured);
		expect(screen.getByText('Script defaults')).toBeTruthy();
		for (const name of [
			'Enable send message', 'Enable start agent', 'Enable child lifecycle commands',
			'Enable scheduling',
		]) {
			expect(screen.queryByRole('switch', { name })).toBeNull();
		}
		expect(updateRemoteSettings).not.toHaveBeenCalled();
	});

	it.each([false, true])('persists ticket changes independently of script policy configuration %s', async (configured) => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({
			features: {
				transcriptSearch: { enabled: false },
				agentCommands: { enabled: true, chatIdDiscovery: false, tickets: true, scriptPolicyConfigured: configured },
			},
		}));
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost);
		await fireEvent.click(screen.getByRole('switch', { name: 'Allow agent ticket changes' }));
		await waitFor(() => expect(store.snapshot?.features.agentCommands.tickets).toBe(false));
		expect(updateRemoteSettings).toHaveBeenCalledExactlyOnceWith({
			features: { agentCommands: { tickets: false } },
		});
		expect(store.snapshot?.features.agentCommands.scriptsEnabled).toBeUndefined();
	});

	it('retries a failed Telegram setup link and resolves it without exposing a chat ID field', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				version: 1,
				telegram: {
					botTokenAvailable: true,
					botUsername: 'garcon_bot',
					botFirstName: 'Garcon',
					recipientUsername: null,
					recipientDisplayName: null,
					recipientLinked: false,
					pendingLink: false,
					linkUrl: null,
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		vi.mocked(beginTelegramRecipientLink)
			.mockRejectedValueOnce(new Error('Could not create the setup link'))
			.mockResolvedValueOnce({
			success: true,
			linkUrl: 'https://t.me/garcon_bot?start=abc',
			settings: makeRemoteSettingsSnapshot({
				version: 2,
				telegram: {
					botTokenAvailable: true,
					botUsername: 'garcon_bot',
					botFirstName: 'Garcon',
					recipientUsername: null,
					recipientDisplayName: null,
					recipientLinked: false,
					pendingLink: true,
					linkUrl: 'https://t.me/garcon_bot?start=abc',
				},
			}),
		});
		vi.mocked(resolveTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 3,
				telegram: {
					botTokenAvailable: true,
					botUsername: 'garcon_bot',
					botFirstName: 'Garcon',
					recipientUsername: 'alice',
					recipientDisplayName: 'Alice',
					recipientLinked: true,
					pendingLink: false,
					linkUrl: null,
				},
			}),
		});
		vi.mocked(sendTelegramTest).mockResolvedValueOnce({ success: true });

		render(RemoteSettingsSectionTestHost);

		expect(screen.queryByLabelText('Chat ID')).toBeNull();
		expect(screen.queryByRole('button', { name: /save token/i })).toBeNull();
		expect(screen.getByRole('button', { name: /test token/i })).toBeTruthy();

		await waitFor(() => {
			expect(beginTelegramRecipientLink).toHaveBeenCalledWith();
		});
		expect(await screen.findByText('Could not create the setup link')).toBeTruthy();
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(beginTelegramRecipientLink).toHaveBeenCalledTimes(2);
		const setupLink = await screen.findByRole('link', {
			name: 'https://t.me/garcon_bot?start=abc',
		});
		expect(setupLink.getAttribute('href')).toBe('https://t.me/garcon_bot?start=abc');
		expect(screen.getByRole('button', { name: /send test/i })).toBeTruthy();
		expect(screen.queryByRole('button', { name: /create link/i })).toBeNull();
		expect(screen.queryByRole('button', { name: /open telegram/i })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: /check for user message/i }));
		expect(resolveTelegramRecipientLink).toHaveBeenCalled();
		expect((await screen.findAllByText('Linked to @alice.')).length).toBeGreaterThan(0);
		const sendTestButton = screen.getByRole('button', { name: /send test/i });
		const recipientLinkedLine = await screen.findByText('Recipient linked.');
		expect(
			sendTestButton.compareDocumentPosition(recipientLinkedLine) &
				Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();

		await fireEvent.click(sendTestButton);
		expect(sendTelegramTest).toHaveBeenCalled();
		const testSentLine = await screen.findByText('Test message sent.');
		expect(
			sendTestButton.compareDocumentPosition(testSentLine) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
	});

	async function startTelegramToggle() {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({
			ui: { notifications: { telegram: { enabled: false } } },
			telegram: {
				botTokenAvailable: true,
				botUsername: 'setup_bot',
				botFirstName: 'Setup',
				recipientUsername: 'recipient',
				recipientDisplayName: 'Recipient',
				recipientLinked: true,
				pendingLink: false,
				linkUrl: null,
			},
		}));
		setTestRemoteSettingsStore(store);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof updateRemoteSettings>>>();
		vi.mocked(updateRemoteSettings).mockReturnValueOnce(pending.promise);
		const panel = render(RemoteSettingsSectionTestHost);
		const toggle = screen.getByRole('switch', { name: 'Telegram notifications' });
		await fireEvent.click(toggle);
		return { panel, toggle, pending, store };
	}

	it('applies a successful Telegram toggle after its panel unmounts without a settings broadcast', async () => {
		const { panel, pending, store } = await startTelegramToggle();
		panel.unmount();
		const settings = makeRemoteSettingsSnapshot({
			version: 2, telegram: store.snapshot!.telegram,
			ui: { notifications: { telegram: { enabled: true } } },
		});
		pending.resolve({ success: true, settings });
		await waitFor(() => expect(store.snapshot?.ui.notifications?.telegram?.enabled).toBe(true));
	});

	it('reports a failed Telegram toggle without allowing a second update while pending', async () => {
		const { pending, toggle } = await startTelegramToggle();
		expect(toggle.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(toggle);
		expect(updateRemoteSettings).toHaveBeenCalledOnce();
		pending.reject(new Error('Settings could not be saved'));
		expect(await screen.findByText('Settings could not be saved')).toBeTruthy();
		expect(toggle.getAttribute('aria-checked')).toBe('false');
		expect(toggle.hasAttribute('disabled')).toBe(false);
	});

	it('renders prompt refinement after commit generation without an enabled switch', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				uiEffective: {
					chatTitle: { enabled: true, agentId: 'claude', model: 'opus', thinkingMode: 'none' },
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						thinkingMode: 'none',
						useCommonDirPrefix: true,
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);

		render(RemoteSettingsSectionTestHost);

		const chatTitle = screen.getByText('Automatically generate chat titles');
		expect(screen.getByText(/also suggests worktree and branch names/)).toBeTruthy();
		const compactionToggle = screen.getByText('Enable agent switch compaction');
		const commitModel = screen.getByText('Commit message model');
		const refinementModel = screen.getByText('Prompt refinement model');
		expect(
			compactionToggle.compareDocumentPosition(commitModel) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(
			chatTitle.compareDocumentPosition(commitModel) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(
			commitModel.compareDocumentPosition(refinementModel) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(screen.queryByText('Generate commit messages')).toBeNull();
		expect(screen.getByText('Add common directory prefix')).toBeTruthy();
		expect(screen.queryByRole('textbox', { name: /generation prompt/i })).toBeNull();
		expect(screen.getAllByRole('button', { name: 'Edit generation prompt' })).toHaveLength(2);
		expect(screen.getAllByRole('button', { name: 'Test model' })).toHaveLength(3);
		expect(
			refinementModel.parentElement?.parentElement?.querySelector('[role="switch"]'),
		).toBeNull();
	});

	it('configures the compaction context window and preserves it across nested saves', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: {
					agentSwitchCompaction: {
						enabled: true,
						agentId: 'claude',
						model: 'opus',
						thinkingMode: 'none',
					},
				},
				uiEffective: {
					agentSwitchCompaction: {
						enabled: true,
						agentId: 'claude',
						model: 'opus',
						thinkingMode: 'none',
						contextWindowTokens: 500_000,
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost);

		const selector = screen.getByRole('combobox', {
			name: 'Compaction model context window',
		}) as HTMLSelectElement;
		expect(Array.from(selector.options).map(({ value, text }) => ({ value, text }))).toEqual([
			{ value: '200000', text: '200,000 tokens' },
			{ value: '500000', text: '500,000 tokens (default)' },
			{ value: '1000000', text: '1,000,000 tokens' },
		]);
		expect(selector.value).toBe('500000');

		await fireEvent.change(selector, { target: { value: '200000' } });
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenLastCalledWith({
				ui: {
					agentSwitchCompaction: {
						enabled: true,
						agentId: 'claude',
						model: 'opus',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
						thinkingMode: 'none',
						contextWindowTokens: 200_000,
						executorId: 'local',
					},
				},
			});
		});

		vi.mocked(updateRemoteSettings).mockClear();
		const card = screen.getByText('Compaction model').closest('.rounded-lg');
		expect(card).toBeTruthy();
		await fireEvent.click(
			within(card as HTMLElement).getByRole('button', { name: 'Claude Opus', description: /Default/ }),
		);
		await fireEvent.click(await screen.findByRole('button', { name: /High Thorough reasoning/ }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenLastCalledWith({
				ui: {
					agentSwitchCompaction: expect.objectContaining({
						thinkingMode: 'high',
						contextWindowTokens: 200_000,
					}),
				},
			});
		});

		vi.mocked(updateRemoteSettings).mockClear();
		await fireEvent.click(screen.getByRole('switch', { name: 'Enable agent switch compaction' }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenLastCalledWith({
				ui: {
					agentSwitchCompaction: expect.objectContaining({
						enabled: false,
						contextWindowTokens: 200_000,
					}),
				},
			});
		});
	});

	it('disables the compaction context-window selector while saving', async () => {
		const store = new RemoteSettingsStore();
		const snapshot = makeRemoteSettingsSnapshot({
			uiEffective: {
				agentSwitchCompaction: {
					enabled: true,
					agentId: 'claude',
					model: 'opus',
					thinkingMode: 'none',
					contextWindowTokens: 500_000,
				},
			},
		});
		store.applySnapshot(snapshot);
		setTestRemoteSettingsStore(store);
		let finishSave!: () => void;
		vi.mocked(updateRemoteSettings).mockImplementationOnce(
			() =>
				new Promise((resolve) => {
					finishSave = () =>
						resolve({
							success: true,
							settings: snapshot,
						});
				}),
		);
		render(RemoteSettingsSectionTestHost);

		const selector = screen.getByRole('combobox', {
			name: 'Compaction model context window',
		}) as HTMLSelectElement;
		await fireEvent.change(selector, { target: { value: '200000' } });
		await waitFor(() => expect(selector.disabled).toBe(true));
		finishSave();
		await waitFor(() => expect(selector.disabled).toBe(false));
	});

	it('keeps direct agents available in title and commit generation selectors', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				uiEffective: {
					chatTitle: { enabled: true, agentId: 'claude', model: 'opus', thinkingMode: 'none' },
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						thinkingMode: 'none',
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);

		render(RemoteSettingsSectionTestHost);

		const [titleTrigger] = screen.getAllByRole('button', {
			name: 'Claude Opus', description: /Default/,
		});
		await fireEvent.click(titleTrigger);
		let groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
		expect(screen.getByRole('button', { name: 'Chat Completions' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Responses' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Anthropic' })).toBeTruthy();

		await fireEvent.click(titleTrigger);
		await waitFor(() => {
			expect(document.querySelectorAll('[data-slot="model-selector-agent-group"]')).toHaveLength(0);
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Codex GPT-5.4', description: /Default/ }));
		groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
	});

	it('tests title, commit, and prompt-refinement models independently', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				uiEffective: {
					chatTitle: {
						enabled: true,
						agentId: 'claude',
						model: 'opus',
						thinkingMode: 'high',
					},
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						thinkingMode: 'max',
					},
					promptRefinement: {
						agentId: 'amp',
						model: 'smart',
						thinkingMode: 'none',
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		vi.mocked(testGenerationModel)
			.mockResolvedValueOnce({ success: true, target: 'chatTitle', durationMs: 8_432 })
			.mockRejectedValueOnce(new ApiError(422, 'unsupported', 'GENERATION_TEST_UNSUPPORTED_EFFORT'))
			.mockRejectedValueOnce(new ApiError(422, 'unsafe', 'GENERATION_TEST_UNSAFE_AGENT'));

		render(RemoteSettingsSectionTestHost);

		const [titleTestButton, commitTestButton, refinementTestButton] = screen.getAllByRole(
			'button',
			{
				name: 'Test model',
			},
		);
		const [titleTestStatus] = screen.getAllByRole('status');
		expect(titleTestStatus.textContent).toBe('');
		await fireEvent.click(titleTestButton);
		await screen.findByText('Model responded in 8.4 s.');
		expect(titleTestStatus.textContent).toBe('Model responded in 8.4 s.');
		expect(testGenerationModel).toHaveBeenNthCalledWith(1, 'chatTitle', expect.any(String));

		await fireEvent.click(commitTestButton);
		await screen.findByText('This agent cannot use the selected effort for one-shot generation.');
		expect(testGenerationModel).toHaveBeenNthCalledWith(2, 'commitMessage', expect.any(String));

		await fireEvent.click(refinementTestButton);
		await screen.findByText(
			'This agent can run tools without asking permission. Choose a safer agent for prompt refinement.',
		);
		expect(testGenerationModel).toHaveBeenNthCalledWith(3, 'promptRefinement', expect.any(String));
	});

	it('tests an out-of-catalog Direct selection with its displayed endpoint metadata', async () => {
		const store = new RemoteSettingsStore();
		const chatTitle = {
			enabled: true,
			agentId: 'direct-openai-compatible',
			model: 'removed-from-catalog',
			apiProviderId: 'custom-provider',
			modelEndpointId: 'custom-endpoint',
			modelProtocol: 'openai-compatible' as const,
			thinkingMode: 'max' as const,
		};
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: { chatTitle },
				uiEffective: { chatTitle },
			}),
		);
		setTestRemoteSettingsStore(store);
		vi.mocked(testGenerationModel).mockResolvedValueOnce({
			success: true,
			target: 'chatTitle',
			durationMs: 12,
		});

		render(RemoteSettingsSectionTestHost);
		await fireEvent.click(screen.getAllByRole('button', { name: 'Test model' })[0]);

		await waitFor(() => {
			expect(testGenerationModel).toHaveBeenCalledWith(
				'chatTitle',
				generationModelTestConfigurationKey(chatTitle),
			);
		});
	});

	it('keeps the Test model button name while a request is running', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				uiEffective: {
					chatTitle: {
						enabled: true,
						agentId: 'claude',
						model: 'opus',
						thinkingMode: 'none',
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		let resolveTest!: (value: { success: true; target: 'chatTitle'; durationMs: number }) => void;
		vi.mocked(testGenerationModel).mockImplementationOnce(
			() =>
				new Promise((resolve) => {
					resolveTest = resolve;
				}),
		);

		render(RemoteSettingsSectionTestHost);
		const testButton = screen.getAllByRole('button', { name: 'Test model' })[0];
		await fireEvent.click(testButton);

		await waitFor(() => expect(testButton.getAttribute('aria-busy')).toBe('true'));
		expect(screen.getAllByRole('button', { name: 'Test model' })[0]).toBe(testButton);

		resolveTest({ success: true, target: 'chatTitle', durationMs: 10 });
		await screen.findByText('Model responded in 10 ms.');
	});

	it('persists title and commit effort as independent generation settings', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: {
					chatTitle: { enabled: true, agentId: 'claude', model: 'opus', thinkingMode: 'none' },
					commitMessage: { agentId: 'codex', model: 'gpt-5.4', thinkingMode: 'low' },
				},
				uiEffective: {
					chatTitle: { enabled: true, agentId: 'claude', model: 'opus', thinkingMode: 'none' },
					commitMessage: { agentId: 'codex', model: 'gpt-5.4', thinkingMode: 'low' },
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost);

		await fireEvent.click(screen.getAllByRole('button', { name: 'Claude Opus', description: /Default/ })[0]);
		await fireEvent.click(await screen.findByRole('button', { name: /High Thorough reasoning/ }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: {
					chatTitle: expect.objectContaining({ thinkingMode: 'high' }),
				},
			});
		});

		vi.mocked(updateRemoteSettings).mockClear();
		await fireEvent.click(screen.getByRole('button', { name: 'Codex GPT-5.4', description: /Low/ }));
		await fireEvent.click(
			await screen.findByRole('button', { name: /Ultra Highest available reasoning effort/ }),
		);
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: {
					commitMessage: expect.objectContaining({ thinkingMode: 'ultra' }),
				},
			});
		});
	});

	it('separates the custom app title from Telegram notifications', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);

		const general = render(RemoteSettingsSectionTestHost, { section: 'general' });
		expect(screen.getByText('Use custom app title')).toBeTruthy();
		expect(screen.queryByText('Telegram notifications')).toBeNull();
		general.unmount();

		render(RemoteSettingsSectionTestHost, { section: 'notifications' });
		expect(screen.getByText('Telegram notifications')).toBeTruthy();
		expect(screen.queryByText('Use custom app title')).toBeNull();
	});

	it('renders pinned chats settings without GitHub status', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);

		render(RemoteSettingsSectionTestHost);

		expect(screen.queryByText('GitHub CLI')).toBeNull();
		const pinnedChatsSelect = screen.getByRole('combobox', { name: 'Pinned chats are added to' });
		expect(
			screen.getByText(/recent-activity sorting also places the newest pinned chats/),
		).toBeTruthy();
		expect(pinnedChatsSelect.getAttribute('aria-describedby')).toBe(
			'remote-pinned-insert-position-hint',
		);
	});

	it('saves a custom app title from remote settings', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);

		render(RemoteSettingsSectionTestHost);

		await fireEvent.click(screen.getByRole('switch', { name: 'Use custom app title' }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: { appIdentity: { title: 'Garcon' } },
			});
		});
		expect(screen.getByText('Changes take effect after you refresh the page.')).toBeTruthy();
		vi.mocked(updateRemoteSettings).mockClear();

		await fireEvent.click(screen.getByRole('button', { name: 'Edit app title: Garcon' }));
		const titleInput = screen.getByLabelText('Title') as HTMLInputElement;
		expect(titleInput.value).toBe('Garcon');
		await fireEvent.input(titleInput, { target: { value: 'Garcon - Work' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Done' }));

		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: { appIdentity: { title: 'Garcon - Work' } },
			});
		});
		expect(store.snapshot?.ui.appIdentity?.title).toBe('Garcon - Work');
	});

	it('rejects a blank custom app title without saving', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);

		render(RemoteSettingsSectionTestHost);

		await fireEvent.click(screen.getByRole('switch', { name: 'Use custom app title' }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: { appIdentity: { title: 'Garcon' } },
			});
		});
		vi.mocked(updateRemoteSettings).mockClear();

		await fireEvent.click(screen.getByRole('button', { name: 'Edit app title: Garcon' }));
		await fireEvent.input(screen.getByLabelText('Title'), { target: { value: '   ' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Done' }));

		expect(await screen.findByText('Title is required.')).toBeTruthy();
		expect(updateRemoteSettings).not.toHaveBeenCalled();
	});

	it('clears a saved custom app title when disabled', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({ ui: { appIdentity: { title: 'Garcon - Work' } } }),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);

		render(RemoteSettingsSectionTestHost);

		const titleSwitch = screen.getByRole('switch', { name: 'Use custom app title' });
		expect(titleSwitch.getAttribute('aria-checked')).toBe('true');
		await fireEvent.click(titleSwitch);

		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: { appIdentity: {} },
			});
		});
		expect(screen.getByText('Changes take effect after you refresh the page.')).toBeTruthy();
		expect(store.snapshot?.ui.appIdentity).toEqual({});
	});

	it('persists the commit directory prefix setting through remote settings', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: {
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						useCommonDirPrefix: true,
					},
				},
				uiEffective: {
					chatTitle: { enabled: true, agentId: 'claude', model: 'opus', thinkingMode: 'none' },
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						thinkingMode: 'none',
						useCommonDirPrefix: true,
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);

		render(RemoteSettingsSectionTestHost);

		await fireEvent.click(
			screen.getByRole('switch', {
				name: 'Prefix generated commit messages with the common directory',
			}),
		);

		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: {
					commitMessage: expect.objectContaining({
						agentId: 'codex',
						model: 'gpt-5.4',
						useCommonDirPrefix: false,
					}),
				},
			});
		});
	});

	it('edits the commit generation prompt transactionally in a dialog', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: {
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						customPrompt: '',
					},
				},
				uiEffective: {
					chatTitle: { enabled: true, agentId: 'claude', model: 'opus', thinkingMode: 'none' },
					commitMessage: {
						agentId: 'codex',
						model: 'gpt-5.4',
						thinkingMode: 'none',
						customPrompt: '',
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);

		render(RemoteSettingsSectionTestHost);

		const [editCommitPrompt] = screen.getAllByRole('button', {
			name: 'Edit generation prompt',
		});
		await fireEvent.click(editCommitPrompt);

		const prompt = screen.getByRole('textbox', { name: 'Edit commit generation prompt' });
		expect((prompt as HTMLTextAreaElement).value).toBe(DEFAULT_COMMIT_MESSAGE_PROMPT);
		expect(screen.getByText('{{files}}')).toBeTruthy();
		expect(screen.getByText('{{diff}}')).toBeTruthy();
		expect(
			(screen.getByRole('button', { name: 'Restore default' }) as HTMLButtonElement).disabled,
		).toBe(true);

		await fireEvent.input(prompt, {
			target: { value: 'Summarize {{files}} with {{diff}}' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: {
					commitMessage: expect.objectContaining({
						customPrompt: 'Summarize {{files}} with {{diff}}',
					}),
				},
			});
		});
		await waitFor(() => {
			expect(screen.queryByRole('dialog')).toBeNull();
		});

		await fireEvent.click(editCommitPrompt);
		expect(
			(
				screen.getByRole('textbox', {
					name: 'Edit commit generation prompt',
				}) as HTMLTextAreaElement
			).value,
		).toBe('Summarize {{files}} with {{diff}}');
		vi.mocked(updateRemoteSettings).mockClear();

		const reopenedPrompt = screen.getByRole('textbox', {
			name: 'Edit commit generation prompt',
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Restore default' }));
		expect((reopenedPrompt as HTMLTextAreaElement).value).toBe(DEFAULT_COMMIT_MESSAGE_PROMPT);
		expect(updateRemoteSettings).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(updateRemoteSettings).not.toHaveBeenCalled();
	});

	it('validates and persists prompt-refinement instructions', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: {
					promptRefinement: {
						agentId: 'claude',
						model: 'opus',
						customPrompt: '',
					},
				},
				uiEffective: {
					promptRefinement: {
						agentId: 'claude',
						model: 'opus',
						thinkingMode: 'none',
						customPrompt: '',
					},
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost);

		const [, editRefinementPrompt] = screen.getAllByRole('button', {
			name: 'Edit generation prompt',
		});
		await fireEvent.click(editRefinementPrompt);
		const prompt = screen.getByRole('textbox', {
			name: 'Edit prompt refinement instructions',
		});
		expect((prompt as HTMLTextAreaElement).value).toBe(DEFAULT_PROMPT_REFINEMENT_PROMPT);
		expect(screen.getByText('{{USER_PROMPT}}')).toBeTruthy();

		await fireEvent.input(prompt, { target: { value: 'Rewrite this draft.' } });
		expect(screen.getByText('The generation prompt must include {{USER_PROMPT}}.')).toBeTruthy();
		expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);

		await fireEvent.input(prompt, {
			target: { value: 'x'.repeat(GENERATION_PROMPT_TEMPLATE_MAX_LENGTH + 1) },
		});
		expect(screen.getByText('The generation prompt cannot exceed 32000 characters.')).toBeTruthy();

		await fireEvent.input(prompt, { target: { value: 'Rewrite: {{USER_PROMPT}}' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenCalledWith({
				ui: {
					promptRefinement: expect.objectContaining({
						customPrompt: 'Rewrite: {{USER_PROMPT}}',
					}),
				},
			});
		});
	});

	it('edits the ticket chat prompt without introducing separate model settings', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				ui: {},
			}),
		);
		setTestRemoteSettingsStore(store);
		mockRemoteSettingsUpdate(store);
		render(RemoteSettingsSectionTestHost, { section: 'automation' });

		expect(screen.queryByRole('button', { name: 'Same as new chat' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit ticket chat prompt' }));
		const prompt = screen.getByRole('textbox', { name: 'Edit ticket chat prompt' });
		expect((prompt as HTMLTextAreaElement).value).toBe(DEFAULT_TICKET_CHAT_PROMPT);
		for (const token of Object.values(TICKET_CHAT_TOKENS)) expect(screen.getByText(token)).toBeTruthy();

		await fireEvent.input(prompt, { target: { value: 'Fix it.' } });
		expect(screen.getByText('The generation prompt must include {{ticket_id}}.')).toBeTruthy();
		expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);

		await fireEvent.input(prompt, { target: { value: '{{ticket_id}} {{ticket}}' } });
		expect(screen.getByText('Unknown template variable. Use the ticket variables listed below.')).toBeTruthy();
		expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);
		await fireEvent.input(prompt, { target: { value: 'Fix: {{ticket_id}}' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenLastCalledWith({
				ui: {
					ticketChat: { customPrompt: 'Fix: {{ticket_id}}' },
				},
			});
		});

		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: 'Edit ticket chat prompt' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Restore default' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => {
			expect(updateRemoteSettings).toHaveBeenLastCalledWith({
				ui: { ticketChat: { customPrompt: '' } },
			});
		});
	});

	it('keeps a failed prompt save in the dialog for retry', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		vi.mocked(updateRemoteSettings).mockRejectedValueOnce(new Error('Settings are unavailable.'));
		render(RemoteSettingsSectionTestHost);

		const [editCommitPrompt] = screen.getAllByRole('button', {
			name: 'Edit generation prompt',
		});
		await fireEvent.click(editCommitPrompt);
		const prompt = screen.getByRole('textbox', { name: 'Edit commit generation prompt' });
		await fireEvent.input(prompt, { target: { value: 'Keep this private draft.' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		expect(await screen.findByText('Settings are unavailable.')).toBeTruthy();
		expect((prompt as HTMLTextAreaElement).value).toBe('Keep this private draft.');
		expect(screen.getByRole('dialog')).toBeTruthy();
	});

	it('keeps the generation prompt dialog open when Escape is pressed during save', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot());
		setTestRemoteSettingsStore(store);
		let rejectUpdate!: (reason?: unknown) => void;
		const updatePromise = new Promise<Awaited<ReturnType<typeof updateRemoteSettings>>>(
			(_resolve, reject) => {
				rejectUpdate = reject;
			},
		);
		vi.mocked(updateRemoteSettings).mockReturnValueOnce(updatePromise);
		render(RemoteSettingsSectionTestHost);

		const [editCommitPrompt] = screen.getAllByRole('button', {
			name: 'Edit generation prompt',
		});
		await fireEvent.click(editCommitPrompt);
		const prompt = screen.getByRole('textbox', { name: 'Edit commit generation prompt' });
		await fireEvent.input(prompt, { target: { value: 'Keep this private draft.' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		const dialog = screen.getByRole('dialog');
		await screen.findByRole('button', { name: 'Saving...' });
		await fireEvent.keyDown(dialog, { key: 'Escape' });
		expect(dialog.isConnected).toBe(true);

		rejectUpdate(new Error('Settings are unavailable.'));
		expect(await screen.findByText('Settings are unavailable.')).toBeTruthy();
		expect((prompt as HTMLTextAreaElement).value).toBe('Keep this private draft.');
		expect(screen.getByRole('dialog')).toBe(dialog);
	});

	it('saves the Telegram bot token and applies the redacted settings snapshot', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 1 }));
		setTestRemoteSettingsStore(store);
		vi.mocked(saveTelegramBotToken).mockResolvedValueOnce({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 2,
				telegram: {
					botTokenAvailable: true,
					botUsername: 'garcon_bot',
					botFirstName: 'Garcon',
					recipientUsername: null,
					recipientDisplayName: null,
					recipientLinked: false,
					pendingLink: true,
					linkUrl: 'https://t.me/garcon_bot?start=abc',
				},
			}),
		});

		render(RemoteSettingsSectionTestHost);

		const input = await screen.findByLabelText('Bot token');
		expect(screen.queryByRole('button', { name: /test token/i })).toBeNull();
		expect(screen.queryByRole('button', { name: /clear token/i })).toBeNull();
		await fireEvent.input(input, { target: { value: 'secret-token' } });
		await fireEvent.click(screen.getByRole('button', { name: /save token/i }));

		expect(saveTelegramBotToken).toHaveBeenCalledWith('secret-token');
		expect(store.snapshot?.telegram.botTokenAvailable).toBe(true);
		expect(
			await screen.findByRole('link', { name: 'https://t.me/garcon_bot?start=abc' }),
		).toBeTruthy();
		expect(screen.queryByText('Token saved for @garcon_bot.')).toBeNull();
		expect(screen.queryByText('Connected as @garcon_bot.')).toBeNull();
		expect(screen.queryByRole('button', { name: /save token/i })).toBeNull();
		expect(screen.getByRole('button', { name: /test token/i })).toBeTruthy();
		expect(
			(screen.getByRole('button', { name: /clear token/i }) as HTMLButtonElement).disabled,
		).toBe(false);
		expect((input as HTMLInputElement).disabled).toBe(true);
		expect(beginTelegramRecipientLink).not.toHaveBeenCalled();
		expect(screen.queryByDisplayValue('secret-token')).toBeNull();
	});

	it('clears the Telegram token and returns to the unset token actions', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				version: 1,
				ui: { notifications: { telegram: { enabled: true } } },
				telegram: {
					botTokenAvailable: true,
					botUsername: 'garcon_bot',
					botFirstName: 'Garcon',
					recipientUsername: 'alice',
					recipientDisplayName: 'Alice',
					recipientLinked: true,
					pendingLink: false,
					linkUrl: null,
				},
			}),
		);
		setTestRemoteSettingsStore(store);
		vi.mocked(clearTelegramBotToken).mockResolvedValueOnce({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 2,
				ui: { notifications: { telegram: { enabled: false } } },
			}),
		});

		render(RemoteSettingsSectionTestHost);

		await fireEvent.click(screen.getByRole('button', { name: /clear token/i }));

		expect(clearTelegramBotToken).toHaveBeenCalled();
		expect(store.snapshot?.telegram.botTokenAvailable).toBe(false);
		expect(store.snapshot?.ui.notifications?.telegram?.enabled).toBe(false);
		expect(screen.getByRole('button', { name: /save token/i })).toBeTruthy();
		expect(screen.queryByRole('button', { name: /test token/i })).toBeNull();
		expect(screen.queryByRole('button', { name: /clear token/i })).toBeNull();
	});

	it('shows the token validation error code when saving fails', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 1 }));
		setTestRemoteSettingsStore(store);
		vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(
			new ApiError(400, 'Raw server token failure', 'telegram_token_test_failed', 'Unauthorized'),
		);

		render(RemoteSettingsSectionTestHost);

		const input = await screen.findByLabelText('Bot token');
		await fireEvent.input(input, { target: { value: 'bad-token' } });
		await fireEvent.click(screen.getByRole('button', { name: /save token/i }));

		expect(saveTelegramBotToken).toHaveBeenCalledWith('bad-token');
		expect(
			await screen.findByText(
				'Telegram token test failed: Unauthorized (telegram_token_test_failed)',
			),
		).toBeTruthy();
		expect(screen.queryByText(/Raw server token failure/)).toBeNull();
		expect(store.snapshot?.telegram.botTokenAvailable).toBe(false);
		expect(beginTelegramRecipientLink).not.toHaveBeenCalled();
	});
});
