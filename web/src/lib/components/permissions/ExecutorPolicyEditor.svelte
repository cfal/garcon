<script lang="ts">
	import { onMount } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { Button } from '$lib/components/ui/button';
	import { getAppShell, getExecutors } from '$lib/context';
	import {
		getExecutorScriptPolicy,
		getWorkspaceScriptPolicy,
		setExecutorScriptPermissions,
		setWorkspaceScriptPermissions,
	} from '$lib/api/script-permissions';
	import {
		CLI_PRESETS,
		SCRIPT_PRESETS,
		cliPreset,
		type CliPreset,
		type ScriptPreset,
		type ExecutorScope,
		type ScriptPermissionKey,
		type ScriptPermissionValue,
		type CliPermissionValue,
		type ExecutorScriptPolicySnapshot,
		type WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { scriptLimitPreset, scriptLimitRules } from '$lib/permissions/script-limit';
	import {
		cliKeys,
		cliScheduleBlock,
		draftFor,
		matchingCliPreset,
		selectScriptPreset,
		workspaceRequest,
		remoteRequest,
		updateScriptRule,
		type PolicyDraft,
	} from './executor-policy';
	import {
		scriptGroups,
		scriptRuleLabels,
		cliGroups,
		cliRuleLabels,
		presetLabels,
	} from './rule-labels';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';

	let {
		executorId,
		label,
		ruleKey,
		onClose,
	}: {
		executorId: string | null;
		label: string;
		ruleKey?: ScriptPermissionKey;
		onClose: () => void;
	} = $props();
	const appShell = getAppShell();
	const executors = getExecutors();
	const missing = $derived(!!executorId && executorId !== 'local' && !executors.get(executorId));
	const formId = $props.id();
	let heading: HTMLHeadingElement;
	let cliHeading = $state<HTMLHeadingElement>();

	const controller = new AbortController();
	const initial = $derived(executorId === null);
	const local = $derived(executorId === 'local');
	let snapshot: WorkspaceScriptPolicySnapshot | ExecutorScriptPolicySnapshot;
	let draft = $state<PolicyDraft>();
	let editorRoot = $state<HTMLDivElement>();
	let focusedRule = $state(false);
	const scriptPresetChoice = $derived(draft ? scriptLimitPreset(draft.script.limit) : 'custom');
	const scriptRules = $derived(draft ? scriptLimitRules(draft.script.limit) : undefined);
	$effect(() => {
		if (!draft || !ruleKey || focusedRule) return;
		const target = editorRoot?.querySelector<HTMLSelectElement>(
			`[data-script-rule-select="${ruleKey}"]`,
		);
		if (!target) return;
		focusedRule = true;
		target.focus({ preventScroll: true });
		target.scrollIntoView?.({ block: 'center' });
	});
	const scheduleBlock = $derived(draft ? cliScheduleBlock(draft) : null);
	const scheduleHints = {
		scope: m.executor_policy_shared_hint,
		transcripts: m.executor_policy_read_hint,
		write: m.executor_policy_write_hint,
	};
	const cliActive = $derived(cliKeys.some((key) => draft?.cliRules[key] === 'allow'));
	let scriptHeading = $state<HTMLHeadingElement>();
	let atCli = $state(false);
	function jump() {
		const target = atCli ? scriptHeading : cliHeading;
		target?.focus({ preventScroll: true });
		target?.scrollIntoView({ block: 'start' });
	}
	let saving = $state(false);
	let error = $state('');
	const scopes = [
		['this-executor', m.executor_policy_here, m.executor_policy_here_hint],
		['direct', m.executor_policy_direct, m.executor_policy_direct_hint],
		['all-executors', m.executor_policy_all, m.executor_policy_all_hint],
	] as const;
	const values = {
		allow: m.executor_policy_allow,
		ask: m.executor_policy_ask,
		deny: m.executor_policy_deny,
	};
	async function load() {
		error = '';
		try {
			snapshot =
				executorId && !local
					? await getExecutorScriptPolicy(executorId, controller.signal)
					: await getWorkspaceScriptPolicy(controller.signal);
			if (!controller.signal.aborted) draft = draftFor(snapshot, initial);
		} catch (reason) {
			error = reason instanceof Error ? reason.message : m.executor_policy_failed();
		}
	}
	onMount(() => {
		heading.focus();
		const scroll = heading.closest('.overflow-y-auto');
		const updateSection = () => {
			atCli =
				!!cliHeading &&
				cliHeading.getBoundingClientRect().top <= heading.getBoundingClientRect().bottom + 72;
		};
		scroll?.addEventListener('scroll', updateSection);

		void load();
		return () => {
			scroll?.removeEventListener('scroll', updateSection);
			controller.abort();
			appShell.setPermissionsDraftDirty(false);
		};
	});
	function cancel() {
		appShell.requestSettingsExit(onClose);
	}
	async function save() {
		if (!draft || saving || missing) return;
		saving = true;
		error = '';
		try {
			if ('executorId' in snapshot)
				await setExecutorScriptPermissions(
					snapshot.executorId,
					remoteRequest(snapshot.policyRevision, draft),
					controller.signal,
				);
			else
				await setWorkspaceScriptPermissions(
					workspaceRequest(snapshot, initial, draft),
					controller.signal,
				);
			if (!controller.signal.aborted) {
				appShell.setPermissionsDraftDirty(false);
				onClose();
			}
		} catch (reason) {
			error = reason instanceof Error ? reason.message : m.settings_save_failed();
		} finally {
			saving = false;
		}
	}
	function changeScriptPreset(choice: string) {
		if (!draft) return;
		if (choice !== 'custom' && !(SCRIPT_PRESETS as readonly string[]).includes(choice)) return;
		draft.script = selectScriptPreset(draft.script, choice as ScriptPreset | 'custom');
	}
	function changeCliPreset(choice: string) {
		if (!draft || !(CLI_PRESETS as readonly string[]).includes(choice)) return;
		const preset = choice as CliPreset;
		draft.cliRules = cliPreset(preset);
		draft.cliPreset = preset;
		if (preset === 'privileged') draft.management = false;
	}
	function changeManagement(checked: boolean) {
		if (!draft) return;
		draft.management = checked;
		draft.cliPreset = matchingCliPreset(draft.cliRules, draft.management);
	}
	function changeScope(kind: 'script' | 'cli', scope: ExecutorScope) {
		if (!draft) return;
		if (kind === 'script') draft.script.scope = scope;
		else draft.cliScope = scope;
	}
</script>

{#snippet controls(
	kind: 'script' | 'cli',
	options: readonly (ScriptPreset | CliPreset)[],
	selected: string | undefined,
	onChange: (value: string) => void,
	scope: ExecutorScope,
)}
	<div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
		{#if kind === 'script'}<h4
				tabindex="-1"
				bind:this={scriptHeading}
				class="scroll-mt-24 font-medium"
			>
				{m.executor_policy_script()}
			</h4>
		{:else}<h4 tabindex="-1" bind:this={cliHeading} class="scroll-mt-24 font-medium">
				{m.executor_policy_cli()}
			</h4>{/if}
		<label class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground"
			>{m.executor_policy_preset()}
			<select
				class="select-native max-w-full"
				value={selected ?? 'custom'}
				onchange={(e) => onChange(e.currentTarget.value)}
			>
				{#each options as option (option)}
					<option value={option}>{presetLabels[option]()}</option>
				{/each}
				<option value="custom" disabled={kind === 'cli'}>{m.executor_policy_custom()}</option>
			</select></label
		>
	</div>
	{#if kind === 'cli' && draft?.management && cliActive}
		<p role="status" class="text-xs text-status-warning-muted-foreground">
			{m.executor_policy_enabled()}
		</p>
	{/if}
	<fieldset class="min-w-0">
		<legend class="font-medium"
			>{kind === 'script'
				? m.executor_policy_script_scope()
				: m.executor_policy_cli_scope()}</legend
		>
		<p class="mb-2 text-xs text-muted-foreground">{m.executor_policy_scope_hint()}</p>
		<div class="divide-y rounded-lg border">
			{#each scopes as [value, title, hint] (value)}
				<label
					class="flex cursor-pointer items-start gap-2 p-2 sm:gap-3 sm:p-3 has-checked:bg-primary/5"
					><input
						class="mt-0.5 size-4 shrink-0 accent-primary"
						type="radio"
						name={kind}
						{value}
						checked={scope === value}
						onchange={() => changeScope(kind, value)}
					/><span>{title()}<span class="block text-xs text-muted-foreground">{hint()}</span></span
					></label
				>
			{/each}
		</div>
	</fieldset>
{/snippet}

<div bind:this={editorRoot} class="space-y-3 text-[0.8125rem] sm:text-sm">
	<div
		class="@container sticky top-0 z-10 space-y-1 border-b bg-background pb-1 before:absolute before:inset-x-0 before:bottom-full before:h-7 before:bg-background"
	>
		<div class="flex min-w-0 items-center gap-1">
			<Button
				variant="ghost"
				size="icon-sm"
				class="-ms-2 min-h-11 sm:ms-0 sm:min-h-8"
				aria-label={m.executors_back()}
				onclick={cancel}
				disabled={saving}><ArrowLeft /></Button
			>
			<h3
				tabindex="-1"
				bind:this={heading}
				title={label}
				class="min-w-0 flex-1 overflow-x-auto whitespace-nowrap text-sm font-medium @max-[16rem]:text-xs"
			>
				{#if initial}
					<span class="@min-[22rem]:hidden">{m.executor_policy_defaults_button()}</span>
					<span class="hidden @min-[22rem]:inline">{label}</span>
				{:else}
					{label}
				{/if}
			</h3>
			{#if draft}
				{#if !local}<Button
						variant="link"
						size="sm"
						class="min-h-11 min-w-10 gap-1 px-0 text-xs @min-[22rem]:px-2 sm:min-h-8"
						aria-label={atCli ? m.executor_policy_script() : m.executor_policy_cli()}
						onclick={jump}
						><span class="@min-[22rem]:hidden"
							>{atCli ? m.executor_policy_jump_script() : m.executor_policy_jump_cli()}</span
						><span class="hidden @min-[22rem]:inline"
							>{atCli ? m.executor_policy_script() : m.executor_policy_cli()}</span
						><span aria-hidden="true">{atCli ? '↑' : '↓'}</span></Button
					>{/if}
				<Button
					class="min-h-11 px-2 @max-[16rem]:text-xs sm:min-h-9 sm:px-4"
					type="submit"
					form={formId}
					disabled={saving || missing}>{saving ? m.common_saving() : m.common_save()}</Button
				>
			{/if}
		</div>
		{#if draft && error}<p role="alert" class="text-destructive">{error}</p>{/if}
		{#if missing}<p role="alert">{m.executor_policy_missing()}</p>
			<Button onclick={() => void executors.refresh()}>{m.common_retry()}</Button>{/if}
	</div>
	{#if local}
		<p class="text-xs text-muted-foreground">{m.executor_policy_local_cli_hint()}</p>
	{/if}
	<p class="text-xs text-muted-foreground">
		{initial ? m.executor_policy_copy() : m.executor_policy_live()}
		{m.executor_policy_separate()}
	</p>
	{#if draft}
		<form
			id={formId}
			onchange={() => appShell.setPermissionsDraftDirty(true)}
			onsubmit={(event) => {
				event.preventDefault();
				void save();
			}}
		>
			<fieldset disabled={saving} class="min-w-0 space-y-3">
				<section class="min-w-0 space-y-3">
					{@render controls(
						'script',
						SCRIPT_PRESETS,
						scriptPresetChoice,
						changeScriptPreset,
						draft.script.scope,
					)}
					{#if scriptRules}
						<div class="space-y-1 text-xs text-muted-foreground">
							<p>{m.script_permissions_value_hint()}</p>
							<p>{m.script_permissions_always_allowed_hint()}</p>
						</div>
						{#each scriptGroups as group (group.id)}
							<div class="divide-y rounded-lg border">
								<h5
									class="rounded-t-lg bg-muted px-3 py-2 text-xs font-medium text-muted-foreground"
								>
									{group.label()}
								</h5>
								{#each group.keys as key (key)}
									<label
										class="flex min-w-0 items-center justify-between gap-2 px-3 py-2"
										data-script-rule={key}
										><span class="min-w-0 wrap-anywhere">{scriptRuleLabels[key]()}</span>
										<select
											class="select-native w-24 shrink-0 sm:w-28"
											data-script-rule-select={key}
											value={scriptRules[key]}
											onchange={(event) => {
												if (draft) {
													draft.script = updateScriptRule(
														draft.script,
														key,
														event.currentTarget.value as ScriptPermissionValue,
													);
												}
											}}
										>
											{#each Object.entries(values) as [value, text] (value)}
												<option {value}>{text()}</option>
											{/each}
										</select></label
									>
								{/each}
							</div>
						{/each}
					{/if}
				</section>
				{#if !local}
					<section class="min-w-0 space-y-3">
						{@render controls('cli', CLI_PRESETS, draft.cliPreset, changeCliPreset, draft.cliScope)}
						{#each cliGroups as group (group.id)}
							<div class="divide-y rounded-lg border">
								<h5
									class="rounded-t-lg bg-muted px-3 py-2 text-xs font-medium text-muted-foreground"
								>
									{group.label()}
								</h5>
								{#if group.id === 'schedules' && scheduleBlock}<p
										class="px-3 py-2 text-xs text-muted-foreground"
									>
										{scheduleHints[scheduleBlock]()}
									</p>{/if}
								{#each group.keys as key (key)}
									{#if scheduleBlock && (key === 'write_schedules' || (key === 'read_schedules' && scheduleBlock !== 'write'))}
										<div class="flex items-center justify-between gap-2 px-3 py-2">
											<span>{cliRuleLabels[key]()}</span><span
												class="w-24 shrink-0 sm:w-28 text-end text-xs text-muted-foreground"
												>{scheduleBlock === 'scope'
													? m.executor_policy_outside()
													: m.executor_policy_unavailable()}</span
											>
										</div>
									{:else}
										<label class="flex min-w-0 items-center justify-between gap-2 px-3 py-2"
											><span class="min-w-0 wrap-anywhere">{cliRuleLabels[key]()}</span>
											<select
												class="select-native w-24 shrink-0 sm:w-28"
												value={draft.cliRules[key]}
												onchange={(event) => {
													if (draft) {
														draft.cliRules[key] = event.currentTarget.value as CliPermissionValue;
														draft.cliPreset = undefined;
													}
												}}
											>
												<option value="allow">{values.allow()}</option><option value="deny"
													>{values.deny()}</option
												>
											</select></label
										>
									{/if}{/each}
							</div>{/each}
					</section>
				{/if}
				{#if !initial && !local}
					<label class="flex items-center gap-2 rounded-lg border p-4"
						><input
							type="checkbox"
							checked={cliActive && draft.management}
							disabled={!cliActive}
							onchange={(event) => changeManagement(event.currentTarget.checked)}
						/>{m.executor_policy_management()}</label
					>
					{#if !cliActive && draft.management}
						<p role="status" class="text-xs text-muted-foreground">
							{m.executor_policy_inactive()}
						</p>
						<Button
							type="button"
							variant="outline"
							onclick={() => {
								if (draft) {
									draft.management = false;
									appShell.setPermissionsDraftDirty(true);
								}
							}}>{m.executor_policy_remove()}</Button
						>
					{/if}
				{/if}
			</fieldset>
		</form>
	{:else if error}<p role="alert">{error}</p>
		<Button onclick={() => void load()}>{m.common_retry()}</Button>
	{:else}<p role="status">{m.common_loading()}</p>{/if}
</div>
