<script lang="ts">
	import type {
		ScriptPermissionKey,
		ScriptPermissionProfile,
		ScriptProfileRules,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import { scriptDefaultGroups, scriptPermissionValueLabel } from './script-permission-editor';
	import { scriptProfileDiff } from './script-profile-model';
	import { scriptProfileName } from './script-profile-names';

	let {
		profile,
		rules,
		base,
		disabled = false,
		onConfirm,
		onClose,
	}: {
		profile: ScriptPermissionProfile;
		rules: ScriptProfileRules;
		base: WorkspaceScriptPolicySnapshot;
		disabled?: boolean;
		onConfirm: (base: WorkspaceScriptPolicySnapshot, rules: ScriptProfileRules) => Promise<void>;
		onClose: () => void;
	} = $props();

	const id = $props.id();
	let saving = $state(false);
	let error = $state<string | null>(null);
	const profileName = $derived(scriptProfileName(profile));
	const changes = $derived(scriptProfileDiff(base.resolvedScriptDefaults, rules));
	const additions = $derived(changes.filter((change) => change.direction === 'addition'));
	const restrictions = $derived(changes.filter((change) => change.direction === 'restriction'));
	const labels = $derived.by(() => {
		const result = new Map<ScriptPermissionKey, string>();
		for (const group of scriptDefaultGroups(rules)) {
			for (const row of group.rows) result.set(row.id, row.label);
		}
		return result;
	});

	async function save(): Promise<void> {
		if (saving || disabled) return;
		saving = true;
		error = null;
		let failed = false;
		try {
			await onConfirm(base, rules);
		} catch (cause) {
			failed = true;
			error = cause instanceof Error ? cause.message : m.settings_save_failed();
		}
		saving = false;
		if (!failed) onClose();
	}
</script>

<Dialog.Root
	open
	requestClose={() => {
		if (!saving) onClose();
	}}
>
	<Dialog.Content
		class="max-h-[calc(100dvh-2rem)] overflow-y-auto p-4 sm:max-w-lg sm:p-6"
		showCloseButton={!saving}
	>
		<Dialog.Header class="min-w-0 pe-8">
			<Dialog.Title class="wrap-anywhere">{m.permission_profile_editor_apply_title()}</Dialog.Title>
			<Dialog.Description class="wrap-anywhere">
				{m.permission_profile_editor_apply_description({ name: profileName })}
			</Dialog.Description>
		</Dialog.Header>
		<div class="grid min-w-0 gap-3 text-sm">
			{#if !base.scriptPolicyConfigured}
				<p class="rounded-md border border-status-warning-border bg-status-warning/20 p-2 text-xs">
					{m.permission_profile_editor_first_apply_warning()}
				</p>
			{/if}
			{#if changes.length === 0}
				<p class="text-muted-foreground">{m.permission_profile_editor_apply_no_changes()}</p>
			{:else}
				{#if additions.length > 0}
					<p
						class="rounded-md border border-status-warning-border bg-status-warning/20 p-2 text-xs"
					>
						{m.permission_profile_editor_apply_widening()}
					</p>
					<section aria-labelledby={`${id}-additions`} class="min-w-0">
						<h3 id={`${id}-additions`} class="text-sm font-semibold">
							{m.permission_profile_editor_apply_additions()}
						</h3>
						<ul class="mt-1 list-disc space-y-1 ps-5">
							{#each additions as change (change.rule)}
								<li>
									{m.permission_profile_editor_apply_change({
										rule: labels.get(change.rule) ?? change.rule,
										from: scriptPermissionValueLabel(change.from),
										to: scriptPermissionValueLabel(change.to),
									})}
								</li>
							{/each}
						</ul>
					</section>
				{/if}
				{#if restrictions.length > 0}
					<section aria-labelledby={`${id}-restrictions`} class="min-w-0">
						<h3 id={`${id}-restrictions`} class="text-sm font-semibold">
							{m.permission_profile_editor_apply_restrictions()}
						</h3>
						<ul class="mt-1 list-disc space-y-1 ps-5">
							{#each restrictions as change (change.rule)}
								<li>
									{m.permission_profile_editor_apply_change({
										rule: labels.get(change.rule) ?? change.rule,
										from: scriptPermissionValueLabel(change.from),
										to: scriptPermissionValueLabel(change.to),
									})}
								</li>
							{/each}
						</ul>
					</section>
				{/if}
			{/if}
			<p class="text-xs text-muted-foreground">{m.permission_profile_editor_apply_affected()}</p>
			<p class="text-xs text-muted-foreground">{m.permission_profile_editor_apply_automation()}</p>
			<p class="text-xs text-muted-foreground">{m.permission_profile_editor_apply_caps()}</p>
			{#if error}
				<p role="alert" class="wrap-anywhere text-sm text-destructive">{error}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<Button
				type="button"
				variant="outline"
				class="min-h-11 sm:min-h-9"
				disabled={saving}
				onclick={onClose}
			>
				{m.common_cancel()}
			</Button>
			<Button
				type="button"
				class="min-h-11 sm:min-h-9"
				disabled={saving || disabled}
				onclick={save}
			>
				{saving ? m.common_saving() : m.permission_profile_editor_apply_save()}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
