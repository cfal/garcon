import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import type { WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
import type { AgentCommandSettingKey, AgentCommandsFeatureSettings } from '$shared/settings';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import AgentCommandsSettingsCardTestHost from './AgentCommandsSettingsCardTestHost.svelte';

const categoryLabels = [
	'Enable chat ID auto-discovery',
	'Enable send message',
	'Enable start agent',
	'Enable child lifecycle commands',
	'Enable scheduling',
	'Enable ticket commands',
];

function commands(
	overrides: Partial<AgentCommandsFeatureSettings> = {},
): AgentCommandsFeatureSettings {
	return {
		enabled: true,
		chatIdDiscovery: true,
		sendMessage: true,
		startAgent: true,
		resumeAgent: true,
		schedule: true,
		tickets: true,
		scriptsEnabled: false,
		scriptPolicyConfigured: false,
		...overrides,
	};
}

function makeStore(agentCommands: AgentCommandsFeatureSettings = commands()): RemoteSettingsStore {
	const store = new RemoteSettingsStore();
	store.applySnapshot(
		makeRemoteSettingsSnapshot({
			features: { transcriptSearch: { enabled: false }, agentCommands },
		}),
	);
	return store;
}

function makeSnapshot(
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	return {
		policyRevision: 'workspace-one',
		scriptsEnabled: false,
		scriptDefaults: {},
		localScriptLimits: { allowWorkspaceReads: false },
		cliDefaults: { rules: {}, scope: 'this-executor' },
		masterEnabled: true,
		scriptPolicyConfigured: false,
		builtInProfiles: [],
		profiles: [],
		resolvedScriptDefaults: SCRIPT_PERMISSION_BUILT_INS,
		...overrides,
	};
}

type FeatureHandler = (
	base: WorkspaceScriptPolicySnapshot,
	key: AgentCommandSettingKey,
	enabled: boolean,
) => Promise<void>;

type EnabledHandler = (base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>;

function renderCard(
	options: {
		snapshot?: WorkspaceScriptPolicySnapshot;
		settings?: RemoteSettingsStore;
		disabled?: boolean;
		onFeature?: FeatureHandler;
		onEnabled?: EnabledHandler;
	} = {},
) {
	const settings = options.settings ?? makeStore();
	const snapshot = options.snapshot ?? makeSnapshot();
	const onFeature = options.onFeature ?? vi.fn<FeatureHandler>(async () => {});
	const onEnabled = options.onEnabled ?? vi.fn<EnabledHandler>(async () => {});
	const view = render(AgentCommandsSettingsCardTestHost, {
		settings,
		snapshot,
		disabled: options.disabled ?? false,
		onFeature,
		onEnabled,
	});
	return { view, settings, snapshot, onFeature, onEnabled };
}

describe('AgentCommandsSettingsCard', () => {
	it('renders the script purpose and routes the master toggle through onFeature without optimistic authorization', async () => {
		const settings = makeStore();
		const update = vi.spyOn(settings, 'update');
		const { snapshot, onFeature } = renderCard({ settings });
		expect(
			screen.getByText('Agents use <garcon-script> in chat to interact with Garcon.'),
		).toBeTruthy();
		const master = screen.getByRole('switch', { name: 'Allow agent commands' });
		const scripts = screen.getByRole('switch', { name: 'Allow garcon-script' });
		expect(master.hasAttribute('data-permission-master')).toBe(true);
		expect(master.getAttribute('aria-checked')).toBe('true');
		expect(scripts.getAttribute('aria-checked')).toBe('false');

		await fireEvent.click(master);
		await waitFor(() =>
			expect(onFeature).toHaveBeenCalledExactlyOnceWith(snapshot, 'enabled', false),
		);
		expect(master.getAttribute('aria-checked')).toBe('true');
		expect(update).not.toHaveBeenCalled();

		settings.applySnapshot(
			makeRemoteSettingsSnapshot({
				features: {
					transcriptSearch: { enabled: false },
					agentCommands: commands({ enabled: false }),
				},
			}),
		);
		await waitFor(() => expect(master.getAttribute('aria-checked')).toBe('false'));
		expect(update).not.toHaveBeenCalled();
	});

	it('renders the six legacy category controls while enabled and unconfigured', () => {
		renderCard();
		expect(screen.getByRole('group', { name: 'Agent command categories' })).toBeTruthy();
		for (const label of categoryLabels) {
			expect(screen.getByRole('switch', { name: label })).toBeTruthy();
		}
	});

	it('reads master and category values from remote settings', () => {
		renderCard({
			settings: makeStore(commands({ enabled: false, schedule: false })),
			snapshot: makeSnapshot({ masterEnabled: true }),
		});
		expect(
			screen.getByRole('switch', { name: 'Allow agent commands' }).getAttribute('aria-checked'),
		).toBe('false');
		expect(screen.queryByRole('switch', { name: 'Enable scheduling' })).toBeNull();
	});

	it('routes category changes through onFeature and keeps controls visible but serialized during a write', async () => {
		let resolveWrite!: () => void;
		const onFeature = vi.fn(
			() =>
				new Promise<void>((resolve) => {
					resolveWrite = resolve;
				}),
		);
		const { snapshot } = renderCard({
			settings: makeStore(commands({ schedule: false })),
			onFeature,
		});
		const schedule = screen.getByRole('switch', { name: 'Enable scheduling' });
		expect(schedule.getAttribute('aria-checked')).toBe('false');

		await fireEvent.click(schedule);
		expect(onFeature).toHaveBeenCalledExactlyOnceWith(snapshot, 'schedule', true);
		const master = screen.getByRole('switch', {
			name: 'Allow agent commands',
		}) as HTMLButtonElement;
		const tickets = screen.getByRole('switch', {
			name: 'Enable ticket commands',
		}) as HTMLButtonElement;
		await waitFor(() => expect(master.disabled).toBe(true));
		expect(tickets.disabled).toBe(true);
		expect(tickets).toBeTruthy();

		resolveWrite();
		await waitFor(() => expect(tickets.disabled).toBe(false));
	});

	it('hides legacy categories once scripts are configured or the master switch is off', async () => {
		const { view, settings, onFeature, onEnabled } = renderCard();
		expect(screen.getByRole('switch', { name: 'Enable scheduling' })).toBeTruthy();

		await view.rerender({
			settings,
			snapshot: makeSnapshot({ scriptPolicyConfigured: true }),
			disabled: false,
			onFeature,
			onEnabled,
		});
		expect(screen.queryByRole('switch', { name: 'Enable scheduling' })).toBeNull();

		settings.applySnapshot(
			makeRemoteSettingsSnapshot({
				features: {
					transcriptSearch: { enabled: false },
					agentCommands: commands({ enabled: false }),
				},
			}),
		);
		await view.rerender({
			settings,
			snapshot: makeSnapshot({ masterEnabled: false }),
			disabled: false,
			onFeature,
			onEnabled,
		});
		expect(screen.queryByRole('switch', { name: 'Enable scheduling' })).toBeNull();
	});

	it('keeps controls visible and disabled while a parent write is pending', () => {
		renderCard({ disabled: true });
		const switches = screen.getAllByRole('switch') as HTMLButtonElement[];
		expect(switches).toHaveLength(8);
		for (const control of switches) expect(control.disabled).toBe(true);
	});

	it('requires a separate confirmation with the first-apply warning before enabling scripts', async () => {
		let resolveSave!: () => void;
		const onEnabled = vi.fn(
			() =>
				new Promise<void>((resolve) => {
					resolveSave = resolve;
				}),
		);
		const { view, settings, onFeature, snapshot } = renderCard({ onEnabled });
		const scriptToggle = screen.getByRole('switch', { name: 'Allow garcon-script' });
		expect(scriptToggle.getAttribute('aria-checked')).toBe('false');
		expect(screen.queryByText(/permanently replaces the legacy/)).toBeNull();

		await fireEvent.click(scriptToggle);
		expect(onEnabled).not.toHaveBeenCalled();
		expect(
			screen.getByText(
				'Enabling scripts completes script setup and permanently replaces the legacy agent command category switches, even when scripts stay off.',
			),
		).toBeTruthy();
		const confirm = screen.getByRole('button', { name: 'Enable scripts' });
		await waitFor(() => expect(document.activeElement).toBe(confirm));
		expect(confirm.getAttribute('aria-describedby')).toBe(
			screen.getByText(/permanently replaces the legacy/).id,
		);
		expect(scriptToggle.getAttribute('aria-checked')).toBe('false');

		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(screen.queryByText(/permanently replaces the legacy/)).toBeNull();
		expect(onEnabled).not.toHaveBeenCalled();
		expect(document.activeElement).toBe(scriptToggle);

		await fireEvent.click(scriptToggle);
		await fireEvent.click(screen.getByRole('button', { name: 'Enable scripts' }));
		expect(onEnabled).toHaveBeenCalledExactlyOnceWith(snapshot, true);
		const saving = screen.getByRole('button', { name: 'Saving...' }) as HTMLButtonElement;
		expect(saving.disabled).toBe(true);
		expect(
			(screen.getByRole('switch', { name: 'Allow garcon-script' }) as HTMLButtonElement).disabled,
		).toBe(true);

		resolveSave();
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Saving...' })).toBeNull());
		await view.rerender({
			settings,
			snapshot: makeSnapshot({ scriptPolicyConfigured: true, scriptsEnabled: true }),
			disabled: false,
			onFeature,
			onEnabled,
		});
		expect(
			screen.getByRole('switch', { name: 'Allow garcon-script' }).getAttribute('aria-checked'),
		).toBe('true');
		expect(screen.queryByRole('switch', { name: 'Enable scheduling' })).toBeNull();
	});

	it('toggles configured scripts directly without the first-apply warning', async () => {
		const { snapshot, onEnabled } = renderCard({
			snapshot: makeSnapshot({ scriptPolicyConfigured: true, scriptsEnabled: false }),
		});
		await fireEvent.click(screen.getByRole('switch', { name: 'Allow garcon-script' }));
		await waitFor(() => expect(onEnabled).toHaveBeenCalledExactlyOnceWith(snapshot, true));
		expect(screen.queryByText(/permanently replaces the legacy/)).toBeNull();
	});

	it('disables configured scripts without a confirmation', async () => {
		const { snapshot, onEnabled } = renderCard({
			snapshot: makeSnapshot({ scriptPolicyConfigured: true, scriptsEnabled: true }),
		});
		await fireEvent.click(screen.getByRole('switch', { name: 'Allow garcon-script' }));
		await waitFor(() => expect(onEnabled).toHaveBeenCalledExactlyOnceWith(snapshot, false));
		expect(screen.queryByText(/permanently replaces the legacy/)).toBeNull();
	});

	it('shows a failed feature write and keeps the confirmed toggle state', async () => {
		const onFeature = vi.fn(async () => {
			throw new Error('Not saved');
		});
		renderCard({ onFeature });
		const master = screen.getByRole('switch', { name: 'Allow agent commands' });
		await fireEvent.click(master);
		await waitFor(() => expect(screen.getByRole('alert').textContent).toBe('Not saved'));
		expect(master.getAttribute('aria-checked')).toBe('true');
	});

	it('keeps the first-apply confirmation open when enabling scripts fails', async () => {
		const onEnabled = vi.fn(async () => {
			throw new Error('Not saved');
		});
		renderCard({ onEnabled });
		const scriptToggle = screen.getByRole('switch', { name: 'Allow garcon-script' });
		await fireEvent.click(scriptToggle);
		await fireEvent.click(screen.getByRole('button', { name: 'Enable scripts' }));
		await waitFor(() => expect(screen.getByRole('alert').textContent).toBe('Not saved'));
		expect(screen.getByRole('button', { name: 'Enable scripts' })).toBeTruthy();
		expect(scriptToggle.getAttribute('aria-checked')).toBe('false');
	});

	it('uses the confirmed snapshot master state before remote settings load', () => {
		renderCard({
			settings: new RemoteSettingsStore(),
			snapshot: makeSnapshot({ masterEnabled: false }),
		});
		expect(
			screen.getByRole('switch', { name: 'Allow agent commands' }).getAttribute('aria-checked'),
		).toBe('false');
		expect(screen.queryByRole('switch', { name: 'Enable scheduling' })).toBeNull();
	});
});
