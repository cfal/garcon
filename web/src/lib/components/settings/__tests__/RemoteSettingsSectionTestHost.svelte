<script lang="ts">
	import { setMinuteClock } from '$lib/context';
	import { MinuteClockStore } from '$lib/stores/minute-clock.svelte';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import type { ExecutorSnapshot } from '$shared/executors';
	import type { AuthStore } from '$lib/stores/auth.svelte';
	import { activeAuthStore, setAuthTestContext } from '$lib/components/auth/__tests__/auth-test-context';
	import AutomationSettingsSection from '../AutomationSettingsSection.svelte';
	import GeneralSettingsSection from '../GeneralSettingsSection.svelte';
	import NotificationsSettingsSection from '../NotificationsSettingsSection.svelte';
	import { setLocalSettings, setModelCatalog, setRemoteSettings } from '$lib/context';
	import { getTestRemoteSettingsStore } from './remote-settings-test-context';
	import { getTestLocalSettingsStore } from './local-settings-test-context';
	import { agentLabelFor } from '$lib/agents/agent-labels.js';
	import {
		DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
	} from '$shared/agents';
	import { THINKING_MODE_VALUES } from '$shared/chat-modes';
	import { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
	import { setTestLocalSettingsStore } from './local-settings-test-context';
	import { onDestroy, untrack } from 'svelte';

	const minuteClock = new MinuteClockStore();
	setMinuteClock(minuteClock);
	onDestroy(() => minuteClock.destroy());

	interface Props {
		section?: 'all' | 'general' | 'automation' | 'notifications';
		executors?: ExecutorSnapshot[] | null;
		auth?: AuthStore;
	}

	let { section = 'all', executors, auth = activeAuthStore() }: Props = $props();
	setAuthTestContext(untrack(() => auth));
	setExecutorsTestContext(untrack(() => executors));

	setRemoteSettings(getTestRemoteSettingsStore());

	setTestLocalSettingsStore(new LocalSettingsStore());
	setLocalSettings(getTestLocalSettingsStore());
	onDestroy(() => getTestLocalSettingsStore().destroy());

	const selectableAgentIds = [
		DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
		DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
		'claude',
		'codex',
		'fx',
	];

	function modelForAgent(agentId: string): { value: string; label: string } {
		if (agentId === 'codex') return { value: 'gpt-5.4', label: 'GPT-5.4' };
		if (agentId === 'claude') return { value: 'opus', label: 'Opus' };
		if (agentId === DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID) {
			return { value: 'chat-model', label: 'Chat Model' };
		}
		if (agentId === DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID) {
			return { value: 'responses-model', label: 'Responses Model' };
		}
		return { value: 'anthropic-model', label: 'Anthropic Model' };
	}

	setModelCatalog({
		forExecutor() { return this; },
		version: 0,
		getModels(agentId: string) {
			return [modelForAgent(agentId)];
		},
		getAgents() {
			return selectableAgentIds;
		},
		getSelectableAgents() {
			return selectableAgentIds;
		},
		getAgent(agentId: string) {
			return {
				id: agentId,
				label: agentLabelFor(agentId),
				description: '',
				supportsFork: true,
				supportsSingleQuery: agentId !== 'fx',
				supportsUpdateProjectPath: true,
				supportsImages: true,
				acceptsApiProviderEndpoints: true,
				supportedProtocols: agentId === 'codex' ? ['openai-compatible'] : ['anthropic-messages'],
				defaultModel: modelForAgent(agentId).value,
			};
		},
		getAgentLabel(agentId: string) {
			return agentLabelFor(agentId);
		},
		getDefaultModel(agentId: string) {
			return modelForAgent(agentId).value;
		},
		getThinkingModes() {
			return THINKING_MODE_VALUES;
		},
		getModelForSelection(agentId: string, model: string) {
			const models = [modelForAgent(agentId)];
			return models.find((entry) => entry.value === model) ?? null;
		},
		selectionFor(_provider: string, model: string) {
			return {
				model,
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			};
		},
		selectionValueFor(_provider: string, model: string) {
			return model;
		},
		refreshIfStale() {
			return Promise.resolve();
		},
		findEndpoint() {
			return null;
		},
	} as never);
</script>

{#if section === 'all' || section === 'general'}
	<GeneralSettingsSection />
{/if}
{#if section === 'all' || section === 'automation'}
	<AutomationSettingsSection />
{/if}
{#if section === 'all' || section === 'notifications'}
	<NotificationsSettingsSection />
{/if}
