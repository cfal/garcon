<script lang="ts">
	import { onMount, tick } from 'svelte';
	import Plus from '@lucide/svelte/icons/plus';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import {
		BROWSER_POLICY_PERMISSION_KINDS,
		BrowserPolicyEditor,
		type BrowserPolicyPermissionKind,
		type BrowserRulePermission,
	} from '$lib/browser/policy/browser-policy-editor.svelte.js';
	import { BROWSER_MAX_POLICY_SITES, type BrowserPermission } from '$shared/browser';
	import * as m from '$lib/paraglide/messages.js';

	let { editor = new BrowserPolicyEditor() }: { editor?: BrowserPolicyEditor } = $props();

	const uid = $props.id();
	let rulesElement = $state<HTMLElement | null>(null);
	const permissionLabels: Record<BrowserPolicyPermissionKind, () => string> = {
		access: m.settings_browser_access,
		downloads: m.settings_browser_downloads,
		uploads: m.settings_browser_uploads,
	};
	const ruleErrors = $derived(editor.ruleErrors);

	onMount(() => {
		void editor.load();
	});

	function isPermission(value: string): value is BrowserPermission {
		return value === 'allow' || value === 'deny';
	}

	function isRulePermission(value: string): value is BrowserRulePermission {
		return value === 'inherit' || isPermission(value);
	}

	async function addRule(): Promise<void> {
		const id = editor.addRule();
		if (!id) return;
		await tick();
		rulesElement?.querySelector<HTMLInputElement>(`[data-browser-rule-pattern="${id}"]`)?.focus();
	}
</script>

<section class="min-w-0 space-y-4" aria-labelledby="{uid}-title">
	<div class="space-y-1">
		<h3 id="{uid}-title" class="text-sm font-medium text-foreground">
			{m.settings_browser_policy_title()}
		</h3>
		<p class="text-sm text-muted-foreground">{m.settings_browser_policy_description()}</p>
	</div>

	{#if editor.status === 'idle' || editor.status === 'loading'}
		<div class="flex items-center justify-center py-12 text-muted-foreground" role="status">
			{m.status_loading()}
		</div>
	{:else if editor.status === 'load-failed'}
		<div
			role="alert"
			class="flex flex-wrap items-center justify-between gap-3 rounded-md border border-status-error-border bg-status-error px-3 py-2 text-sm text-status-error-foreground"
		>
			<span class="min-w-0 break-words">{editor.loadError}</span>
			<Button variant="outline" size="sm" onclick={() => void editor.load()}>
				{m.common_retry()}
			</Button>
		</div>
	{:else}
		<form
			class="space-y-4"
			onsubmit={(event) => {
				event.preventDefault();
				void editor.save();
			}}
		>
			<fieldset class="rounded-lg border border-border bg-muted/50 px-4 py-2">
				<legend class="px-1 text-sm font-medium text-foreground">
					{m.settings_browser_defaults()}
				</legend>
				<div class="divide-y divide-border">
					{#each BROWSER_POLICY_PERMISSION_KINDS as kind (kind)}
						<div class="flex flex-wrap items-center justify-between gap-3 py-2">
							<label class="text-sm text-foreground" for="{uid}-default-{kind}">
								{permissionLabels[kind]()}
							</label>
							<select
								id="{uid}-default-{kind}"
								class="select-native shrink-0"
								value={editor.defaults[kind]}
								disabled={editor.saving}
								onchange={(event) => {
									const value = event.currentTarget.value;
									if (isPermission(value)) editor.setDefault(kind, value);
								}}
							>
								<option value="allow">{m.settings_browser_allow()}</option>
								<option value="deny">{m.settings_browser_deny()}</option>
							</select>
						</div>
					{/each}
				</div>
			</fieldset>

			<div class="space-y-2" bind:this={rulesElement}>
				<div class="flex flex-wrap items-center justify-between gap-2">
					<div class="min-w-0">
						<h4 class="text-sm font-medium text-foreground">{m.settings_browser_sites()}</h4>
						<p class="text-xs text-muted-foreground">{m.settings_browser_sites_hint()}</p>
					</div>
					<Button
						type="button"
						variant="outline"
						size="sm"
						disabled={!editor.canAddRule || editor.saving}
						title={editor.canAddRule
							? undefined
							: m.settings_browser_sites_limit({ count: BROWSER_MAX_POLICY_SITES })}
						onclick={() => void addRule()}
					>
						<Plus />
						{m.settings_browser_add_site()}
					</Button>
				</div>
				{#if editor.rules.length === 0}
					<p
						class="rounded-md border border-dashed border-border px-3 py-4 text-center text-sm text-muted-foreground"
					>
						{m.settings_browser_sites_empty()}
					</p>
				{:else}
					<ul class="space-y-2">
						{#each editor.rules as rule, index (rule.id)}
							{@const error = ruleErrors[rule.id]}
							<li class="space-y-2 rounded-lg border border-border bg-muted/30 p-3">
								<div class="flex items-start gap-2">
									<div class="min-w-0 flex-1">
										<label class="sr-only" for="{uid}-pattern-{rule.id}">
											{m.settings_browser_site_pattern({ index: index + 1 })}
										</label>
										<Input
											id="{uid}-pattern-{rule.id}"
											data-browser-rule-pattern={rule.id}
											value={rule.pattern}
											placeholder={m.settings_browser_site_pattern_placeholder()}
											autocomplete="off"
											autocapitalize="off"
											spellcheck="false"
											disabled={editor.saving}
											aria-invalid={error ? true : undefined}
											aria-describedby={error ? `${uid}-pattern-error-${rule.id}` : undefined}
											oninput={(event) => editor.setRulePattern(rule.id, event.currentTarget.value)}
										/>
										{#if error}
											<p id="{uid}-pattern-error-{rule.id}" class="mt-1 text-xs text-destructive">
												{error}
											</p>
										{/if}
									</div>
									<Button
										type="button"
										variant="ghost"
										size="icon"
										class="shrink-0 text-muted-foreground hover:text-destructive"
										aria-label={m.settings_browser_remove_site({ index: index + 1 })}
										title={m.settings_browser_remove_site({ index: index + 1 })}
										disabled={editor.saving}
										onclick={() => editor.removeRule(rule.id)}
									>
										<Trash2 />
									</Button>
								</div>
								<div class="flex flex-wrap gap-3">
									{#each BROWSER_POLICY_PERMISSION_KINDS as kind (kind)}
										<label class="flex items-center gap-2 text-xs text-muted-foreground">
											{permissionLabels[kind]()}
											<select
												class="select-native select-native-compact"
												value={rule[kind]}
												disabled={editor.saving}
												onchange={(event) => {
													const value = event.currentTarget.value;
													if (isRulePermission(value))
														editor.setRulePermission(rule.id, kind, value);
												}}
											>
												<option value="inherit">{m.settings_browser_inherit()}</option>
												<option value="allow">{m.settings_browser_allow()}</option>
												<option value="deny">{m.settings_browser_deny()}</option>
											</select>
										</label>
									{/each}
								</div>
							</li>
						{/each}
					</ul>
				{/if}
			</div>

			<div class="flex flex-wrap items-center justify-end gap-3">
				{#if editor.saveError}
					<p role="alert" class="min-w-0 flex-1 break-words text-sm text-destructive">
						{editor.saveError}
					</p>
				{:else if editor.saved}
					<p role="status" class="min-w-0 flex-1 text-sm text-muted-foreground">
						{m.settings_browser_saved()}
					</p>
				{/if}
				<Button
					type="submit"
					size="sm"
					disabled={!editor.canSave}
					aria-busy={editor.saving || undefined}
				>
					{editor.saving ? m.settings_browser_saving() : m.settings_browser_save()}
				</Button>
			</div>
		</form>
	{/if}
</section>
