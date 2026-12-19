<script lang="ts">
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Play from '@lucide/svelte/icons/play';
	import SettingsModelSelector from '$lib/components/model-selector/SettingsModelSelector.svelte';
	import type { ModelSelectorMode } from '$lib/components/model-selector/model-selector-types';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch/index.js';
	import { getExecutors, getModelCatalog, getRemoteSettings } from '$lib/context';
	import { executorStatus } from '$lib/executors/executors-store.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import {
		DEFAULT_COMMIT_MESSAGE_PROMPT,
		DEFAULT_PROMPT_REFINEMENT_PROMPT,
	} from '$shared/generation-prompts';
	import { parseAgentSwitchContextWindowTokens } from '$shared/handoff-sizing';
	import GenerationPromptDialog, {
		type GenerationPromptKind,
	} from './GenerationPromptDialog.svelte';
	import {
		RemoteGenerationSettingsCardState,
		type GenerationSettingsKey,
	} from './remote-generation-settings-card-state.svelte.ts';

	interface Props {
		settingsKey: GenerationSettingsKey;
		enabledLabel?: string;
		modelLabel: string;
		blurb?: string;
		showDirectoryPrefix?: boolean;
		promptKind?: GenerationPromptKind;
	}

	let {
		settingsKey,
		enabledLabel,
		modelLabel,
		blurb,
		showDirectoryPrefix = false,
		promptKind,
	}: Props = $props();
	let promptDialogOpen = $state(false);

	const remoteSettings = getRemoteSettings();
	const executors = getExecutors();
	const modelCatalog = getModelCatalog();
	const selectorMode: ModelSelectorMode = {
		executor: 'select',
		agent: 'select',
		source: 'select',
		surface: 'settings',
		effort: 'select',
	};
	const cardState: RemoteGenerationSettingsCardState = new RemoteGenerationSettingsCardState({
		remoteSettings,
		get modelCatalog() {
			return modelCatalog.forExecutor(cardState.executorId);
		},
		get settingsKey() {
			return settingsKey;
		},
		get enabledLabel() {
			return enabledLabel;
		},
	});

	const remoteExecutor = $derived.by(() => {
		const id = cardState.executorId;
		if (id === 'local') return null;
		if (!executors.hasSnapshot) return { label: m.executors_remote(), unavailable: false };
		const host = executors.get(id);
		const unavailable = !executors.isReady(id);
		const label = executors.label(id);
		return {
			label: host && unavailable ? `${label} (${executorStatus(host)})` : label,
			unavailable,
		};
	});

	let defaultPrompt = $derived(
		promptKind === 'prompt-refinement'
			? DEFAULT_PROMPT_REFINEMENT_PROMPT
			: DEFAULT_COMMIT_MESSAGE_PROMPT,
	);

	function generationAgents(executorId: string) {
		const catalog = modelCatalog.forExecutor(executorId);
		return catalog.getSelectableAgents().filter((id) => catalog.getAgent(id)?.supportsSingleQuery);
	}

	async function savePrompt(customPrompt: string) {
		const result = await cardState.persistPrompt(customPrompt);
		if (result.ok) promptDialogOpen = false;
		return result;
	}

	function saveContextWindow(event: Event): void {
		const contextWindowTokens = parseAgentSwitchContextWindowTokens(
			Number((event.currentTarget as HTMLSelectElement).value),
		);
		if (contextWindowTokens !== null) {
			void cardState.persistContextWindowTokens(contextWindowTokens);
		}
	}
</script>

<div role="group" aria-label={modelLabel} class="@container bg-muted/50 border border-border rounded-lg px-4">
	{#if cardState.saveError}
		<div
			class="mt-3 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-sm text-destructive"
		>
			{cardState.saveError}
		</div>
	{/if}

	{#if cardState.hasEnabledSwitch && enabledLabel}
		<div class="flex items-center justify-between gap-3 py-2">
			<div class="text-sm font-medium text-foreground">{enabledLabel}</div>
			<Switch
				checked={cardState.enabled}
				onCheckedChange={async (next) => {
					await cardState.persistEnabled(Boolean(next));
				}}
				aria-label={enabledLabel}
			/>
		</div>
	{/if}

	{#if settingsKey === 'chatTitle' || cardState.enabled || cardState.selectionUnavailable}
		{#if cardState.enabled && settingsKey === 'agentSwitchCompaction'}
			<div class="flex flex-wrap items-center justify-between gap-3 py-2">
				<label for="agent-switch-context-window" class="text-sm font-medium text-foreground">
					{m.settings_agent_switch_compaction_context_window()}
				</label>
				<select
					id="agent-switch-context-window"
					class="select-native"
					value={cardState.contextWindowTokens}
					disabled={cardState.isSaving}
					onchange={saveContextWindow}
				>
					<option value={200000}>{m.settings_context_window_200000()}</option>
					<option value={500000}>{m.settings_context_window_500000()}</option>
					<option value={1000000}>{m.settings_context_window_1000000()}</option>
				</select>
			</div>
		{/if}

		<div class="grid items-start gap-3 pb-1 pt-2 @sm:grid-cols-[minmax(8rem,1fr)_auto]">
			<div class="min-w-0 pt-1.5 text-sm font-medium text-foreground">
				{modelLabel}
				{#if remoteExecutor}
					<p role="status" class="wrap-anywhere text-xs font-normal {remoteExecutor.unavailable ? 'text-destructive' : 'text-muted-foreground'}">
						{remoteExecutor.label}
					</p>
				{/if}
			</div>
			<div class="flex min-w-0 flex-col items-start @sm:items-end @sm:[--model-trigger-justify:end]">
				<Button
					variant={cardState.isAuto ? 'secondary' : 'ghost'}
					size="sm"
					aria-pressed={cardState.isAuto}
					disabled={cardState.isSaving}
					onclick={() => cardState.persistAuto()}>{m.settings_generation_auto_local()}</Button
				>
				<SettingsModelSelector
					value={cardState.selectorValue}
					mode={selectorMode}
					getSelectableAgentIds={generationAgents}
					onChange={(next) => cardState.persistSelection(next)}
					align="end"
					side="bottom"
					disabled={cardState.isSaving}
				/>
				<Button
					variant="outline"
					size="sm"
					class="mt-1.5 text-base sm:text-sm"
					disabled={cardState.isSaving || cardState.testing}
					onclick={() => cardState.runGenerationModelTest()}
					aria-busy={cardState.testing}
					aria-label={m.settings_generation_model_test()}
				>
					{#if cardState.testing}
						<LoaderCircle class="animate-spin" />
						{m.settings_generation_model_test_running()}
					{:else}
						<Play />
						{m.settings_generation_model_test()}
					{/if}
				</Button>
				<div
					class="mt-1 min-h-4 max-w-[min(100%,24rem)] wrap-anywhere text-xs leading-4 @sm:text-right"
					role="status"
					aria-live="polite"
				>
					{#if cardState.visibleTestResult}
						<span class="block text-muted-foreground">
							{m.settings_generation_model_test_response({
								duration: cardState.formatDuration(cardState.visibleTestResult.durationMs),
							})}
						</span>
					{:else if cardState.visibleTestError}
						<span class="block text-destructive">{cardState.visibleTestError}</span>
					{/if}
				</div>
			</div>
		</div>

		{#if blurb}
			<div class="pb-2 text-xs leading-4 text-muted-foreground">{blurb}</div>
		{/if}

		{#if promptKind}
			<div class="flex justify-end py-2">
				<Button
					variant="outline"
					size="sm"
					disabled={cardState.isSaving}
					onclick={() => {
						promptDialogOpen = true;
					}}
				>
					<Pencil />
					{m.settings_generation_prompt_edit()}
				</Button>
			</div>
		{/if}

		{#if showDirectoryPrefix}
			<div class="flex items-center justify-between gap-3 py-2">
				<div class="text-sm font-medium text-foreground">
					{m.settings_commit_add_common_directory_prefix()}
				</div>
				<Switch
					checked={cardState.directoryPrefixEnabled}
					onCheckedChange={async (next) => {
						await cardState.persistDirectoryPrefixEnabled(Boolean(next));
					}}
					aria-label={m.settings_commit_add_common_directory_prefix_aria()}
				/>
			</div>
		{/if}
	{/if}
</div>

{#if promptDialogOpen && promptKind}
	<GenerationPromptDialog
		kind={promptKind}
		initialPrompt={cardState.customPrompt}
		{defaultPrompt}
		onSave={savePrompt}
		onCancel={() => {
			promptDialogOpen = false;
		}}
	/>
{/if}
