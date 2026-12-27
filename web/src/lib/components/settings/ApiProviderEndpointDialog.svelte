<script lang="ts">
	import ProviderProxyDialog from './ProviderProxyDialog.svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Textarea } from '$lib/components/ui/textarea';
	import { Switch } from '$lib/components/ui/switch';
	import * as Select from '$lib/components/ui/select';
	import { untrack } from 'svelte';
	import { getModelCatalog, getApiProviders, getExecutors } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import RefreshCwIcon from '@lucide/svelte/icons/refresh-cw';
	import Network from '@lucide/svelte/icons/network';
	import type { ApiProtocol } from '$shared/api-providers';
	import type { ApiProviderTemplateId } from '$shared/api-provider-templates';
	import { ApiProviderEndpointDialogState } from './api-provider-endpoint-dialog-state.svelte';
	import type { ApiKeyProviderDraft } from './api-key-provider';
	import { discardCredentialsOnSessionChange } from '$lib/components/auth/discard-credentials.svelte.js';

	let {
		open = false,
		protocol,
		endpointId = null,
		templateId = 'custom',
		duplicate = false,
		initialKeyDraft,
		onOpenChange = () => undefined,
	} = $props<{
		open?: boolean;
		protocol: ApiProtocol;
		endpointId?: string | null;
		templateId?: ApiProviderTemplateId;
		duplicate?: boolean;
		initialKeyDraft?: ApiKeyProviderDraft;
		onOpenChange?: (open: boolean) => void;
	}>();

	const rootModelCatalog = getModelCatalog();
	const providers = getApiProviders();
	const executors = getExecutors();
	let executorId = $state('local');
	const modelCatalog = $derived(rootModelCatalog.forExecutor(executorId));
	const dialog = new ApiProviderEndpointDialogState({
		get modelCatalog() {
			return modelCatalog;
		},
		providers,
		isExecutorReady: () => executors.isReady(executorId),
		getProtocol: () => protocol,
		getEndpointId: () => endpointId,
		getTemplateId: () => templateId,
		getDuplicate: () => duplicate,
		getInitialKeyDraft: () => initialKeyDraft,
		onSaved: () => onOpenChange(false),
	});

	$effect(() => {
		dialog.open = open;
		if (open) {
			untrack(() => {
				executorId = initialExecutorId();
				void dialog.load();
			});
		}
		return () => dialog.dispose();
	});

	discardCredentialsOnSessionChange(() => dialog.discardCredentials());

	$effect(() => {
		if (dialog.profileOutdated) untrack(() => dialog.discardCredentials());
	});

	const unlistedExecutorIds = $derived(
		dialog.accessExecutorIds.filter((id) => !executors.executors.some((executor) => executor.id === id)),
	);

	function initialExecutorId(): string {
		const found = endpointId ? providers.findEndpoint(endpointId) : null;
		if (!found) return 'local';

		const assignedExecutors = executors.executors.filter((executor) =>
			providers.isAssigned(executor.id, found.apiProvider.id),
		);
		const readyExecutor = assignedExecutors.find((executor) => executors.isReady(executor.id));
		return readyExecutor?.id ?? assignedExecutors[0]?.id ?? 'local';
	}

	function selectExecutor(value: string): void {
		if (dialog.isSaving || value === executorId) return;
		dialog.clearProbeResults();
		executorId = value;
	}

	function handleModelsInput(event: Event) {
		const target = event.currentTarget as HTMLTextAreaElement;
		dialog.modelsText = target.value;
		dialog.syncDefaultModelWithModels();
	}

	function requestClose(): void {
		if (!dialog.isSaving) onOpenChange(false);
	}
</script>

<Dialog.Root {open} {requestClose}>
	<Dialog.Content
		class="flex h-dvh w-full max-w-full flex-col rounded-none border-0 p-0 sm:h-auto sm:max-h-[calc(100dvh-2rem)] sm:max-w-3xl sm:rounded-lg sm:border"
	>
		<Dialog.Header class="border-b border-border px-6 py-4">
			<Dialog.Title>{dialog.title}</Dialog.Title>
			<Dialog.Description>{dialog.description}</Dialog.Description>
		</Dialog.Header>

		<form
			class="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-6"
			onsubmit={(event) => {
				event.preventDefault();
				void dialog.save();
			}}
		>
			<fieldset class="contents" disabled={dialog.isSaving || dialog.isInitializing}>
				{#if dialog.apiProviderId}
					<p class="text-sm text-muted-foreground">
						{m.settings_provider_shared_warning()}
					</p>
				{/if}
				<div class="grid gap-2">
					<label class="text-sm font-medium" for="api-provider-label"
						>{m.settings_api_provider_dialog_display_name()}</label
					>
					<Input id="api-provider-label" bind:value={dialog.label} />
				</div>

				<div class="grid gap-2">
					<label class="text-sm font-medium" for="api-provider-base-url"
						>{m.settings_api_provider_dialog_base_url()}</label
					>
					<Input
						id="api-provider-base-url"
						bind:value={dialog.baseUrl}
						placeholder={dialog.baseUrlPlaceholder}
						aria-describedby={dialog.originChangeNotices.length > 0 ? 'api-provider-origin-change' : undefined}
					/>
					{#if dialog.originChangeNotices.length > 0}
						<div id="api-provider-origin-change" role="status" class="grid gap-1 text-xs text-status-warning-muted-foreground">
							{#each dialog.originChangeNotices as notice (notice)}
								<p>{notice}</p>
							{/each}
						</div>
					{/if}
				</div>

				<div class="grid gap-2">
					<label class="text-sm font-medium" for="api-provider-api-key"
						>{m.settings_api_provider_dialog_api_key()}</label
					>
					<Input
						id="api-provider-api-key"
						type="password"
						bind:value={dialog.apiKey}
						autocomplete="off"
						spellcheck={false}
						disabled={dialog.keyRemovalSelected}
						required={dialog.apiKeyEntryRequired}
						placeholder={dialog.apiKeyPlaceholder}
						aria-describedby={dialog.apiKeyStatusText ? 'api-provider-api-key-status' : undefined}
					/>
					{#if dialog.apiKeyStatusText}
						<div class="flex flex-wrap items-center justify-between gap-2">
							<p id="api-provider-api-key-status" role="status" class="text-xs text-muted-foreground">
								{dialog.apiKeyStatusText}
							</p>
							{#if dialog.keyRemovalSelected}
								<Button type="button" variant="outline" size="sm" onclick={() => dialog.undoKeyRemoval()}
									>{m.settings_api_provider_dialog_keep_saved_key()}</Button
								>
							{:else if dialog.canRemoveSavedKey}
								<Button type="button" variant="outline" size="sm" onclick={() => dialog.selectKeyRemoval()}
									>{m.settings_api_provider_dialog_remove_saved_key()}</Button
								>
							{/if}
						</div>
					{/if}
				</div>

				{#if dialog.configuredHeaderNames.length > 0}
					<div class="grid gap-2">
						<span id="api-provider-private-headers" class="text-sm font-medium"
							>{m.settings_api_provider_dialog_private_headers()}</span
						>
						<ul aria-labelledby="api-provider-private-headers" class="flex min-w-0 flex-wrap gap-1.5">
							{#each dialog.configuredHeaderNames as name, index (index)}
								<li class="break-all rounded-md border border-border bg-muted px-2 py-0.5 font-mono text-xs text-foreground">
									{name}
								</li>
							{/each}
						</ul>
						<div class="flex flex-wrap items-center justify-between gap-2">
							<p role="status" class="min-w-0 flex-1 text-xs text-muted-foreground">
								{dialog.headerRemovalSelected
									? m.settings_api_provider_dialog_private_headers_removing()
									: m.settings_api_provider_dialog_private_headers_description()}
							</p>
							{#if dialog.headerRemovalSelected}
								<Button type="button" variant="outline" size="sm" onclick={() => dialog.undoHeaderRemoval()}
									>{m.settings_api_provider_dialog_keep_private_headers()}</Button
								>
							{:else if dialog.canRemoveHeaders}
								<Button type="button" variant="outline" size="sm" onclick={() => dialog.selectHeaderRemoval()}
									>{m.settings_api_provider_dialog_remove_private_headers()}</Button
								>
							{/if}
						</div>
					</div>
				{/if}

				<fieldset class="min-w-0 space-y-2">
					<legend class="mb-2 text-sm font-medium">{m.settings_provider_available_on()}</legend>
					{#snippet executorAccess(id: string, label: string)}
						<label
							class="flex min-w-0 cursor-pointer items-center gap-2 rounded-md border border-border bg-card px-3 py-2 text-sm"
						>
							<Network class="size-4 shrink-0 text-file-icon-folder" aria-hidden="true" />
							<span class="min-w-0 flex-1 break-words">{label}</span>
							<Switch
								aria-label={label}
								checked={dialog.executorIds.includes(id)}
								disabled={dialog.isSaving}
								onCheckedChange={(checked) => dialog.setExecutorSelected(id, checked)}
							/>
						</label>
					{/snippet}
					<div class="grid min-w-0 gap-2 sm:grid-cols-2">
						{#each executors.executors as executor (executor.id)}
							{@render executorAccess(executor.id, executor.label)}
						{/each}
						{#each unlistedExecutorIds as id (id)}
							{@render executorAccess(id, m.settings_api_provider_dialog_unlisted_executor({ id }))}
						{/each}
					</div>
				</fieldset>

				{#if executors.hasRemoteExecutors}
					<div class="grid gap-2">
						<label class="text-sm font-medium" for="api-provider-executor"
							>{m.settings_provider_test_from()}</label
						>
						<select
							id="api-provider-executor"
							class="h-9 min-w-0 w-full rounded-md border border-input bg-background px-3 text-base pointer-fine:text-sm"
							value={executorId}
							onchange={(event) => selectExecutor(event.currentTarget.value)}
						>
							{#each executors.executors as executor (executor.id)}
								<option value={executor.id}>{executor.label}</option>
							{/each}
						</select>
					</div>
				{/if}
				{#if !dialog.canProbe}
					<p class="text-sm text-muted-foreground">
						{m.settings_provider_test_requirements()}
					</p>
				{/if}

				<div class="grid gap-2">
					<label class="text-sm font-medium" for="api-provider-default-model"
						>{m.settings_api_provider_dialog_default_model()}</label
					>
					<Select.Root
						type="single"
						value={dialog.defaultModel}
						onValueChange={(value) => {
							if (value) dialog.defaultModel = value;
						}}
					>
						<Select.Trigger
							id="api-provider-default-model"
							class="w-full"
							disabled={!dialog.hasModels}
							aria-label={m.settings_api_provider_dialog_default_model()}
						>
							{dialog.defaultModelLabel}
						</Select.Trigger>
						<Select.Content>
							{#each dialog.modelOptions as model (model.value)}
								<Select.Item value={model.value} label={model.label}>{model.label}</Select.Item>
							{/each}
						</Select.Content>
					</Select.Root>
				</div>

				<div class="grid gap-2">
					<div class="flex items-center justify-between gap-3">
						<label class="text-sm font-medium" for="api-provider-models"
							>{m.settings_api_provider_dialog_models()}</label
						>
						<Button
							type="button"
							variant="outline"
							size="sm"
							onclick={() => dialog.fetchModels()}
							disabled={!dialog.canFetchModels}
						>
							<RefreshCwIcon class="mr-1 size-3.5" />
							{dialog.isFetchingModels
								? m.settings_api_provider_dialog_fetching_models()
								: m.settings_api_provider_dialog_fetch_models()}
						</Button>
					</div>
					<Textarea
						autoSize={false}
						id="api-provider-models"
						class="h-40 max-h-60 resize-y overflow-y-auto [field-sizing:fixed]"
						value={dialog.modelsText}
						oninput={handleModelsInput}
						rows={6}
						placeholder={m.settings_api_provider_dialog_models_placeholder()}
					/>
				</div>

				<div class="flex items-center justify-between rounded-lg border border-border p-3">
					<div>
						<div class="text-sm font-medium">
							{m.settings_api_provider_dialog_supports_images()}
						</div>
						<div class="text-xs text-muted-foreground">
							{m.settings_api_provider_dialog_supports_images_description()}
						</div>
					</div>
					<Switch
						checked={dialog.supportsImages}
						onCheckedChange={(checked) => {
							dialog.supportsImages = Boolean(checked);
						}}
						aria-label={m.settings_api_provider_dialog_supports_images()}
					/>
				</div>

				{#if dialog.usesOpenAiCapabilityToggles}
					<label class="flex items-start justify-between gap-3 rounded-lg border border-border p-3">
						<div>
							<div class="text-sm font-medium">
								{m.settings_api_provider_capability_chat_completions_label()}
							</div>
							<div class="text-xs text-muted-foreground">
								{m.settings_api_provider_capability_chat_completions_description()}
							</div>
						</div>
						<Switch
							checked={dialog.supportsChatCompletionsApi}
							onCheckedChange={(checked) => dialog.setSupportsChatCompletionsApi(Boolean(checked))}
							aria-label={m.settings_api_provider_capability_chat_completions_label()}
						/>
					</label>

					<label class="flex items-start justify-between gap-3 rounded-lg border border-border p-3">
						<div>
							<div class="text-sm font-medium">
								{m.settings_api_provider_capability_responses_label()}
							</div>
							<div class="text-xs text-muted-foreground">
								{m.settings_api_provider_capability_responses_description()}
							</div>
						</div>
						<Switch
							checked={dialog.supportsResponsesApi}
							onCheckedChange={(checked) => dialog.setSupportsResponsesApi(Boolean(checked))}
							aria-label={m.settings_api_provider_capability_responses_label()}
						/>
					</label>
				{/if}

				{#if dialog.visibleError}
					<div
						class="rounded border border-destructive/30 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					>
						{dialog.visibleError}
					</div>
				{/if}

				{#if dialog.testMessage}
					<div
						class="rounded border border-status-success-border bg-status-success px-3 py-2 text-sm text-status-success-foreground"
					>
						{dialog.testMessage}
					</div>
				{/if}

				<div>
					<ProviderProxyDialog target={{
						label: [dialog.label, ...dialog.executorIds.map(id => executors.label(id))].join(' · '),
						policy: dialog.proxy,
						kind: 'draft',
						save: policy => dialog.applyProxy(policy),
					}} />
				</div>

				<Dialog.Footer>
					<Button type="button" variant="outline" onclick={requestClose}
						>{m.settings_api_provider_dialog_cancel()}</Button
					>
					<Button
						type="button"
						variant="outline"
						onclick={() => dialog.test()}
						disabled={!dialog.canTest}
					>
						{dialog.isTesting
							? m.settings_api_provider_dialog_testing()
							: `Test from ${executors.label(executorId)}`}
					</Button>
					<Button type="submit" disabled={!dialog.canSave}>
						{dialog.isSaving
							? m.settings_api_provider_dialog_saving()
							: m.settings_api_provider_dialog_save()}
					</Button>
				</Dialog.Footer>
			</fieldset>
		</form>
	</Dialog.Content>
</Dialog.Root>
