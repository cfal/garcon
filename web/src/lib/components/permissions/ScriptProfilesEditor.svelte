<script lang="ts">
	import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
	import type {
		ScriptPermissionKey,
		ScriptPermissionProfile,
		ScriptPermissionProfileChange,
		ScriptPermissionValue,
		ScriptProfileRules,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import { PermissionsSettingsOperationError } from './permissions-settings-session.svelte';
	import ScriptProfileApplyDialog from './ScriptProfileApplyDialog.svelte';
	import ScriptProfileDeleteDialog from './ScriptProfileDeleteDialog.svelte';
	import ScriptProfileRuleTable from './ScriptProfileRuleTable.svelte';
	import { scriptDefaultGroups } from './script-permission-editor';
	import {
		sameScriptProfileRules,
		scriptProfileNameError,
		scriptProfilesMatchingDefaults,
		uniqueScriptProfileName,
		type ScriptProfileNameError,
	} from './script-profile-model';
	import { scriptProfileName } from './script-profile-names';

	interface ProfileDraft {
		readonly kind: 'create' | 'update';
		readonly id: string;
		readonly name: string;
		readonly rules: ScriptProfileRules;
		readonly baselineRules: ScriptProfileRules;
		readonly baselineName: string | null;
		readonly base: WorkspaceScriptPolicySnapshot;
		readonly serial: number;
		readonly submittedCreate?: ScriptPermissionProfile;
	}

	let {
		snapshot,
		disabled = false,
		reviewRequired = false,
		focusRule,
		reviewRules,
		onReviewRule,
		onDirty,
		onProfileChange,
		onApply,
	}: {
		snapshot: WorkspaceScriptPolicySnapshot;
		disabled?: boolean;
		reviewRequired?: boolean;
		focusRule?: ScriptPermissionKey;
		reviewRules?: readonly ScriptPermissionKey[];
		onReviewRule?: (rule: ScriptPermissionKey) => void;
		onDirty?: (dirty: boolean) => void;
		onProfileChange: (
			base: WorkspaceScriptPolicySnapshot,
			change: ScriptPermissionProfileChange,
		) => Promise<void>;
		onApply: (base: WorkspaceScriptPolicySnapshot, rules: ScriptProfileRules) => Promise<void>;
	} = $props();

	const id = $props.id();
	let selectedId = $state<string | null>(null);
	let draft = $state.raw<ProfileDraft | null>(null);
	let draftSerial = 0;
	let saving = $state(false);
	let error = $state<string | null>(null);
	let failedSnapshot = $state.raw<WorkspaceScriptPolicySnapshot | null>(null);
	let mergeNotice = $state<string | null>(null);
	let showDefaultRules = $state(false);
	let pendingApply = $state.raw<{
		readonly profile: ScriptPermissionProfile;
		readonly rules: ScriptProfileRules;
		readonly base: WorkspaceScriptPolicySnapshot;
	} | null>(null);
	let pendingDelete = $state.raw<{
		readonly profile: ScriptPermissionProfile;
		readonly base: WorkspaceScriptPolicySnapshot;
	} | null>(null);

	const allProfiles = $derived([...snapshot.builtInProfiles, ...snapshot.profiles]);
	const builtInIds = $derived(new Set(snapshot.builtInProfiles.map((profile) => profile.id)));
	const matchingProfiles = $derived(
		scriptProfilesMatchingDefaults(snapshot.resolvedScriptDefaults, allProfiles),
	);
	const activeProfile = $derived.by(() => {
		const profiles = allProfiles;
		const uniqueMatch = matchingProfiles.length === 1 ? matchingProfiles[0] : undefined;
		const requested = selectedId ?? uniqueMatch?.id ?? profiles[0]?.id;
		return profiles.find((profile) => profile.id === requested) ?? profiles[0];
	});
	const defaultSummary = $derived.by(() => {
		const uniqueMatch = matchingProfiles.length === 1 ? matchingProfiles[0] : undefined;
		if (uniqueMatch) {
			return {
				text: m.permission_profile_editor_default_match({ name: scriptProfileName(uniqueMatch) }),
				detail: null,
			};
		}
		if (matchingProfiles.length > 1) {
			return {
				text: m.permission_profile_editor_default_multiple({
					names: matchingProfiles.map((profile) => scriptProfileName(profile)).join(', '),
				}),
				detail: null,
			};
		}
		return {
			text: m.permission_profile_editor_default_custom(),
			detail: m.permission_profile_editor_default_custom_detail(),
		};
	});
	const nameError = $derived(draft ? scriptProfileNameError(draft.name, snapshot, draft.id) : null);
	const draftChanged = $derived.by(() => {
		if (!draft) return false;
		if (draft.kind === 'create') return true;
		return (
			draft.name.trim() !== (draft.baselineName ?? '').trim() ||
			!sameScriptProfileRules(draft.rules, draft.baselineRules)
		);
	});
	const dirty = $derived(draft !== null && draftChanged);
	const latestProfile = $derived(snapshot.profiles.find((profile) => profile.id === draft?.id));
	const createConflict = $derived(draft?.kind === 'create' && latestProfile !== undefined);
	const deleted = $derived(draft?.kind === 'update' && !latestProfile);
	const canSaveDraft = $derived(
		draft !== null &&
			!deleted &&
			!createConflict &&
			!reviewRequired &&
			!nameError &&
			!saving &&
			!disabled &&
			(draft.kind === 'create' || draftChanged),
	);
	const draftGroups = $derived(draft ? scriptDefaultGroups(draft.rules) : []);
	const draftBaselineGroups = $derived(draft ? scriptDefaultGroups(draft.baselineRules) : []);
	const draftResetKey = $derived(
		draft ? `${draft.base.policyRevision}:${draft.id}:${draft.serial}` : '',
	);

	$effect(() => {
		onDirty?.(dirty);
	});

	$effect(() => {
		if (focusRule) showDefaultRules = true;
	});

	$effect(() => {
		const current = draft;
		const latest = latestProfile;
		if (!current || !latest || saving || snapshot === failedSnapshot) return;
		if (current.kind === 'create') {
			const submitted = current.submittedCreate;
			if (
				!submitted ||
				submitted.name !== latest.name ||
				!sameScriptProfileRules(submitted.rules, latest.rules)
			)
				return;

			selectedId = latest.id;
			error = null;
			if (
				current.name.trim() === latest.name &&
				sameScriptProfileRules(current.rules, latest.rules)
			) {
				draft = null;
				return;
			}
			draft = {
				...current,
				kind: 'update',
				base: snapshot,
				baselineName: latest.name,
				baselineRules: latest.rules,
			};
			mergeNotice = m.permission_profile_merge_updated();
			return;
		}
		if (
			current.baselineName === latest.name &&
			sameScriptProfileRules(current.baselineRules, latest.rules)
		)
			return;

		const renamed = current.name.trim() !== current.baselineName;
		const overlaps: string[] = [];
		if (renamed && latest.name !== current.baselineName && latest.name !== current.name.trim()) {
			overlaps.push(`${m.permission_profile_editor_name_label()}: ${latest.name}`);
		}
		const rules = { ...latest.rules };
		for (const group of scriptDefaultGroups(latest.rules)) {
			for (const row of group.rows) {
				const key = row.id;
				if (current.rules[key] === current.baselineRules[key]) continue;
				if (
					latest.rules[key] !== current.baselineRules[key] &&
					latest.rules[key] !== current.rules[key]
				) {
					overlaps.push(`${row.label}: ${row.effective}`);
				}
				rules[key] = current.rules[key];
			}
		}
		draft = {
			...current,
			base: snapshot,
			baselineName: latest.name,
			baselineRules: latest.rules,
			name: renamed ? current.name : latest.name,
			rules,
		};
		error = null;
		mergeNotice = overlaps.length
			? m.permission_profile_merge_overlap({ fields: overlaps.join(', ') })
			: m.permission_profile_merge_updated();
	});

	function nameErrorMessage(cause: ScriptProfileNameError): string {
		switch (cause) {
			case 'required':
				return m.permission_profile_editor_name_required();
			case 'too-long':
				return m.permission_profile_editor_name_too_long();
			case 'control':
				return m.permission_profile_editor_name_invalid();
			case 'reserved':
				return m.permission_profile_editor_name_reserved();
			case 'duplicate':
				return m.permission_profile_editor_name_duplicate();
		}
	}

	function selectProfile(profile: ScriptPermissionProfile): void {
		if (draft || disabled) return;
		selectedId = profile.id;
		error = null;
	}

	function startCreate(sourceName: string, sourceRules: ScriptProfileRules): void {
		if (draft || disabled) return;
		const base = snapshot;
		const existingNames = [...base.builtInProfiles, ...base.profiles].map(
			(profile) => profile.name,
		);
		mergeNotice = null;
		failedSnapshot = null;
		draftSerial += 1;
		draft = {
			kind: 'create',
			id: crypto.randomUUID(),
			name: uniqueScriptProfileName(sourceName, existingNames),
			rules: { ...sourceRules },
			baselineRules: { ...sourceRules },
			baselineName: null,
			base,
			serial: draftSerial,
		};
		error = null;
	}

	function newProfile(): void {
		const sourceRules = activeProfile?.rules ?? snapshot.resolvedScriptDefaults;
		startCreate(m.permission_profile_editor_new_default_name(), sourceRules);
	}

	function duplicateProfile(profile: ScriptPermissionProfile): void {
		const suffix = ` ${m.permission_profile_editor_copy_suffix()}`;
		const base = snapshot;
		const existingNames = [...base.builtInProfiles, ...base.profiles].map((entry) => entry.name);
		const name = uniqueScriptProfileName(scriptProfileName(profile), existingNames, suffix);
		startCreate(name, profile.rules);
	}

	function editProfile(profile: ScriptPermissionProfile): void {
		if (draft || disabled || builtInIds.has(profile.id)) return;
		mergeNotice = null;
		failedSnapshot = null;
		draftSerial += 1;
		selectedId = profile.id;
		draft = {
			kind: 'update',
			id: profile.id,
			name: profile.name,
			rules: { ...profile.rules },
			baselineRules: { ...profile.rules },
			baselineName: profile.name,
			base: snapshot,
			serial: draftSerial,
		};
		error = null;
	}

	function cancelDraft(): void {
		if (saving) return;
		if (createConflict && latestProfile) selectedId = latestProfile.id;
		draft = null;
		error = null;
	}

	function changeName(value: string): void {
		if (!draft || saving || disabled) return;
		draft = { ...draft, name: value };
		error = null;
	}

	function changeRule(rule: ScriptPermissionKey, value: ScriptPermissionValue): void {
		if (!draft || saving || disabled || draft.rules[rule] === value) return;
		draft = { ...draft, rules: { ...draft.rules, [rule]: value } };
		error = null;
	}

	function patchRules(patch: Partial<Record<ScriptPermissionKey, ScriptPermissionValue>>): void {
		if (!draft || saving || disabled) return;
		const rules = { ...draft.rules };
		let changed = false;
		for (const rule of SCRIPT_PERMISSION_KEYS) {
			const value = patch[rule];
			if (value !== undefined && rules[rule] !== value) {
				rules[rule] = value;
				changed = true;
			}
		}
		if (!changed) return;
		draft = { ...draft, rules };
		error = null;
	}

	async function saveDraft(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		const current = draft;
		if (!current || saving || disabled || nameError || !canSaveDraft) return;
		const profile: ScriptPermissionProfile = {
			id: current.id,
			name: current.name.trim(),
			rules: { ...current.rules },
		};
		const change: ScriptPermissionProfileChange =
			current.kind === 'create' ? { kind: 'create', profile } : { kind: 'update', profile };
		saving = true;
		error = null;
		try {
			await onProfileChange(current.base, change);
			if (draft === current) {
				selectedId = profile.id;
				draft = null;
			}
		} catch (cause) {
			if (draft === current) {
				failedSnapshot = snapshot;
				const failure = cause instanceof Error ? (cause.cause ?? cause) : cause;
				if (
					current.kind === 'create' &&
					(!(failure instanceof PermissionsSettingsOperationError) ||
						failure.conflict?.kind === 'outcome-unknown')
				) {
					draft = { ...current, submittedCreate: profile };
				}
				error = cause instanceof Error ? cause.message : m.settings_save_failed();
			}
		} finally {
			saving = false;
		}
	}

	function requestApply(): void {
		const profile = activeProfile;
		if (!profile || draft || disabled) return;
		pendingApply = { profile, rules: { ...profile.rules }, base: snapshot };
	}

	function requestDelete(): void {
		const profile = activeProfile;
		if (!profile || draft || disabled || builtInIds.has(profile.id)) return;
		pendingDelete = { profile, base: snapshot };
	}

	async function deleteProfile(
		base: WorkspaceScriptPolicySnapshot,
		profile: ScriptPermissionProfile,
	): Promise<void> {
		await onProfileChange(base, { kind: 'delete', id: profile.id });
		if (selectedId === profile.id) selectedId = null;
	}
</script>

<div class="grid min-w-0 gap-3">
	<div class="grid min-w-0 gap-1">
		<div class="flex min-w-0 flex-wrap items-start justify-between gap-2">
			<div class="min-w-0">
				<p class="flex min-w-0 flex-wrap items-baseline gap-x-2 text-sm">
					<span class="font-medium">{m.permission_profile_editor_workspace_default()}</span>
					<span class="wrap-anywhere">{defaultSummary.text}</span>
				</p>
				{#if defaultSummary.detail}
					<p class="text-xs text-muted-foreground">{defaultSummary.detail}</p>
				{/if}
			</div>
			<Button
				type="button"
				variant="outline"
				size="sm"
				class="min-h-11 sm:min-h-9"
				aria-expanded={showDefaultRules}
				aria-controls={`${id}-default-rules`}
				onclick={() => {
					showDefaultRules = !showDefaultRules;
				}}
			>
				{showDefaultRules
					? m.permission_profile_editor_hide_rules()
					: m.permission_profile_editor_view_rules()}
			</Button>
		</div>
		{#if showDefaultRules}
			<div data-permission-installed id={`${id}-default-rules`} class="border-t border-border pt-2">
				<ScriptProfileRuleTable
					rules={snapshot.resolvedScriptDefaults}
					{reviewRules}
					{onReviewRule}
				/>
			</div>
		{/if}
	</div>

	<p class="text-xs text-muted-foreground">{m.permission_profile_editor_help()}</p>

	<div
		role="group"
		aria-label={m.permission_profile_editor_profiles()}
		class="flex min-w-0 flex-wrap items-center gap-2"
	>
		{#each allProfiles as profile (profile.id)}
			{@const active = draft === null && activeProfile?.id === profile.id}
			<Button
				type="button"
				size="sm"
				variant={active ? 'default' : 'outline'}
				class="h-auto min-h-11 min-w-0 max-w-full py-2 whitespace-normal wrap-anywhere sm:min-h-9"
				aria-pressed={active}
				disabled={disabled || draft !== null}
				onclick={() => selectProfile(profile)}
			>
				{scriptProfileName(profile)}
			</Button>
		{/each}
		<Button
			type="button"
			size="sm"
			variant="outline"
			class="h-auto min-h-11 min-w-0 max-w-full py-2 whitespace-normal wrap-anywhere sm:min-h-9"
			disabled={disabled || draft !== null}
			onclick={newProfile}
		>
			{m.permission_profile_editor_new()}
		</Button>
	</div>

	{#if draft}
		<section aria-labelledby={`${id}-draft`} class="border-t border-border pt-3">
			<form class="grid min-w-0 gap-3" onsubmit={saveDraft}>
				<h3 id={`${id}-draft`} class="text-sm font-semibold">
					{draft.kind === 'create'
						? m.permission_profile_editor_new()
						: m.permission_profile_editor_edit_title()}
				</h3>
				<div class="grid min-w-0 gap-1">
					<label class="text-sm font-medium" for={`${id}-name`}>
						{m.permission_profile_editor_name_label()}
					</label>
					<Input
						id={`${id}-name`}
						value={draft.name}
						disabled={saving || disabled}
						aria-invalid={nameError !== null}
						aria-describedby={nameError ? `${id}-name-error` : undefined}
						oninput={(event) => changeName(event.currentTarget.value)}
					/>
					{#if nameError}
						<p id={`${id}-name-error`} class="text-xs text-destructive">
							{nameErrorMessage(nameError)}
						</p>
					{/if}
				</div>
				{#if deleted}
					<p role="alert">{m.permission_profile_merge_deleted()}</p>
				{:else if mergeNotice}
					<p role="status" class="wrap-anywhere text-sm">{mergeNotice}</p>
				{/if}
				<PermissionEditor
					groups={draftGroups}
					baselineGroups={draftBaselineGroups}
					resetKey={draftResetKey}
					disabled={saving || disabled}
					onRuleChange={changeRule}
					onPatch={patchRules}
					{focusRule}
					{reviewRules}
					{onReviewRule}
				/>
				{#if createConflict && snapshot !== failedSnapshot && !saving}
					<p role="alert" class="text-sm text-destructive">
						{m.permission_profile_editor_create_conflict()}
					</p>
				{:else if error}
					<p role="alert" class="wrap-anywhere text-sm text-destructive">{error}</p>
				{/if}
				<div
					class="flex min-w-0 flex-wrap items-center justify-end gap-2 border-t border-border pt-2"
				>
					{#if dirty}
						<p class="me-auto text-xs text-muted-foreground" role="status">
							{m.permission_profile_editor_unsaved()}
						</p>
					{/if}
					<Button
						type="button"
						variant="outline"
						class="min-h-11 sm:min-h-9"
						disabled={saving}
						onclick={cancelDraft}
					>
						{m.common_cancel()}
					</Button>
					<Button type="submit" class="min-h-11 sm:min-h-9" disabled={!canSaveDraft}>
						{saving ? m.common_saving() : m.permission_profile_editor_save_profile()}
					</Button>
				</div>
			</form>
		</section>
	{:else if activeProfile}
		{@const profile = activeProfile}
		{@const builtIn = builtInIds.has(profile.id)}
		<section
			aria-labelledby={`${id}-profile`}
			class="grid min-w-0 gap-2 border-t border-border pt-3"
		>
			<div class="min-w-0">
				<h3 id={`${id}-profile`} class="wrap-anywhere text-sm font-semibold">
					{scriptProfileName(profile)}
				</h3>
				<p class="text-xs text-muted-foreground">
					{builtIn
						? m.permission_profile_editor_built_in()
						: m.permission_profile_editor_custom_label()}
					<span aria-hidden="true">·</span>
					{m.permission_profile_editor_rule_count({ count: SCRIPT_PERMISSION_KEYS.length })}
				</p>
			</div>
			<div class="flex min-w-0 flex-wrap items-center justify-between gap-2">
				<div class="flex min-w-0 flex-wrap gap-2">
					{#if !builtIn}
						<Button
							type="button"
							size="sm"
							variant="outline"
							class="min-h-11 sm:min-h-9"
							{disabled}
							onclick={() => editProfile(profile)}
						>
							{m.permission_profile_editor_edit_rules()}
						</Button>
					{/if}
					<Button
						type="button"
						size="sm"
						variant="outline"
						class="min-h-11 sm:min-h-9"
						{disabled}
						onclick={() => duplicateProfile(profile)}
					>
						{m.permission_profile_editor_duplicate()}
					</Button>
					{#if !builtIn}
						<Button
							type="button"
							size="sm"
							variant="outline"
							class="min-h-11 sm:min-h-9"
							{disabled}
							onclick={requestDelete}
						>
							{m.permission_profile_editor_delete()}
						</Button>
					{/if}
				</div>
				<Button
					type="button"
					size="sm"
					class="min-h-11 sm:min-h-9"
					{disabled}
					onclick={requestApply}
				>
					{m.permission_profile_editor_set_default()}
				</Button>
			</div>
			{#if builtIn}
				<p class="text-xs text-muted-foreground">{m.permission_profile_editor_built_in_note()}</p>
			{/if}
			<ScriptProfileRuleTable rules={profile.rules} {reviewRules} {onReviewRule} />
		</section>
	{/if}
</div>

{#if pendingApply}
	<ScriptProfileApplyDialog
		profile={pendingApply.profile}
		rules={pendingApply.rules}
		base={pendingApply.base}
		{disabled}
		onConfirm={onApply}
		onClose={() => {
			pendingApply = null;
		}}
	/>
{/if}

{#if pendingDelete}
	<ScriptProfileDeleteDialog
		profile={pendingDelete.profile}
		base={pendingDelete.base}
		{disabled}
		onDelete={deleteProfile}
		onClose={() => {
			pendingDelete = null;
		}}
	/>
{/if}
