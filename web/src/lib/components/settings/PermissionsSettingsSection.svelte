<script lang="ts">
	import { onMount, tick } from 'svelte';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import { getAppShell, getExecutors, getRemoteSettings } from '$lib/context';
	import { getAuthToken, onAuthRejection } from '$lib/auth/session';
	import { isBrowserDataCurrent } from '$lib/utils/browser-data-lifetime';
	import type { PermissionSettingsTarget } from '$lib/stores/app-shell.svelte';
	import type { AgentCommandSettingKey } from '$shared/settings';
	import type {
		CliDefaults,
		ScriptPermissionKey,
		ScriptPermissionProfileChange,
		ScriptProfileRules,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import AgentCommandsSettingsCard from './AgentCommandsSettingsCard.svelte';
	import CliDefaultsEditor from '../permissions/CliDefaultsEditor.svelte';
	import ExecutorPermissionsTable from '../permissions/ExecutorPermissionsTable.svelte';
	import ScriptProfilesEditor from '../permissions/ScriptProfilesEditor.svelte';
	import { ExecutorPermissionsSession } from '../permissions/executor-permissions-session.svelte';
	import {
		PermissionsSettingsOperationError,
		PermissionsSettingsSession,
		type PermissionsSettingsConflictKind,
		type PermissionsSettingsErrorKind,
	} from '../permissions/permissions-settings-session.svelte';

	type PermissionSection = PermissionSettingsTarget['section'];

	const WORKSPACE_READ_RULES: readonly ScriptPermissionKey[] = [
		'list_chats',
		'search_transcripts',
		'read_chat',
		'read_chat_details',
		'add_row_other',
		'chat_status',
		'discover_agents',
		'manage_chats',
		'read_schedules',
		'manage_schedules',
		'export_chat',
		'fork_chat',
	];

	const appShell = getAppShell();
	const remoteSettings = getRemoteSettings();
	const executors = getExecutors();
	const workspaceSession = new PermissionsSettingsSession({ settings: remoteSettings });
	const executorSession = new ExecutorPermissionsSession({
		executors,
		refreshWorkspace: () => workspaceSession.refresh(),
	});
	const id = $props.id();

	let mounted = $state(false);
	let rootElement = $state<HTMLElement | null>(null);
	let navElement = $state<HTMLElement | null>(null);
	let scriptsHeadingElement = $state<HTMLElement | null>(null);
	let scriptsDirty = $state(false);
	let executorsDirty = $state(false);
	let cliDirty = $state(false);
	let savedNotice = $state(false);
	let targetNotice = $state<string | null>(null);
	let focusRule = $state<ScriptPermissionKey | undefined>(undefined);
	let activeSection = $state<PermissionSection>('scripts');
	let applyingToken: number | null = null;

	const snapshot = $derived(workspaceSession.snapshot);
	const dirty = $derived(snapshot !== null && (scriptsDirty || executorsDirty || cliDirty));
	const localReady = $derived(executors.hasSnapshot ? executors.isReady('local') : null);

	const hostPolicies = $derived.by(() => {
		const blocked: { executorId: string; label: string }[] = [];
		const unknown: { executorId: string; label: string }[] = [];
		const current = snapshot;
		if (!current) return { blocked, unknown };
		if (!current.localScriptLimits.allowWorkspaceReads) {
			blocked.push({ executorId: 'local', label: executors.label('local') });
		}
		for (const row of executorSession.rows) {
			if (row.status === 'ready' && row.snapshot) {
				if (!row.snapshot.scriptLimits.allowWorkspaceReads) {
					blocked.push({ executorId: row.executorId, label: row.executor.label });
				}
			} else {
				unknown.push({ executorId: row.executorId, label: row.executor.label });
			}
		}
		return { blocked, unknown };
	});

	const reviewRules = $derived(hostPolicies.blocked.length > 0 ? WORKSPACE_READ_RULES : []);

	const navigation = $derived([
		{ section: 'scripts' as const, label: m.settings_permissions_section_nav_scripts() },
		{ section: 'executors' as const, label: m.settings_permissions_section_nav_executors() },
		{ section: 'cli' as const, label: m.settings_permissions_section_nav_cli() },
	]);

	const statusText = $derived.by(() => {
		if (workspaceSession.conflict) return conflictKindText(workspaceSession.conflict.kind);
		if (targetNotice) return targetNotice;
		if (workspaceSession.saving) return m.settings_permissions_section_saving();
		if (workspaceSession.loading && snapshot === null)
			return m.settings_permissions_section_loading();
		if (savedNotice && !workspaceSession.error) return m.settings_permissions_section_saved();
		return '';
	});

	const topError = $derived.by(() => {
		const error = workspaceSession.error;
		if (!error) return null;
		if (error.kind === 'save-failed' && snapshot !== null) return null;
		return error;
	});

	onMount(() => {
		mounted = true;
		const disposeWorkspace = workspaceSession.initialize();
		const stopAuthRejection = onAuthRejection(() => {
			applyingToken = null;
			focusRule = undefined;
			appShell.setPermissionsDraftDirty(false);
			appShell.dismissPendingSettingsDiscard();
			const pending = appShell.permissionTarget;
			if (pending) appShell.consumePermissionTarget(pending.token);
		});
		return () => {
			mounted = false;
			applyingToken = null;
			focusRule = undefined;
			stopAuthRejection();
			appShell.setPermissionsDraftDirty(false);
			appShell.dismissPendingSettingsDiscard();
			disposeWorkspace();
			executorSession.dispose();
			const pending = appShell.permissionTarget;
			if (pending) appShell.consumePermissionTarget(pending.token);
		};
	});

	$effect(() => {
		appShell.setPermissionsDraftDirty(dirty);
	});

	$effect(() => {
		if (!dirty) return;
		const guard = (event: BeforeUnloadEvent) => {
			if (!isBrowserDataCurrent()) return;
			event.preventDefault();
			event.returnValue = '';
		};
		window.addEventListener('beforeunload', guard);
		return () => window.removeEventListener('beforeunload', guard);
	});

	$effect(() => {
		if (!mounted) return;
		const target = appShell.permissionTarget;
		if (!target || !appShell.showSettings || appShell.settingsTab !== 'permissions') return;
		if (!snapshot) {
			if (workspaceSession.error?.kind === 'auth-invalidated') {
				appShell.consumePermissionTarget(target.token);
			}
			return;
		}
		if (target.section === 'executors' && target.executorId && target.executorId !== 'local') {
			const row = executorSession.rows.find(
				(candidate) => candidate.executorId === target.executorId,
			);
			if (!row) {
				if (!executors.hasSnapshot || executors.error !== null || executors.loading) return;
			} else if (row.status === 'loading') {
				return;
			}
		}
		if (applyingToken === target.token) return;
		applyingToken = target.token;
		void applyPermissionTarget(target);
	});

	function errorKindText(kind: PermissionsSettingsErrorKind): string {
		switch (kind) {
			case 'load-failed':
				return m.settings_permissions_section_load_failed();
			case 'save-failed':
				return m.settings_permissions_section_save_failed();
			case 'auth-invalidated':
				return m.settings_permissions_section_auth_invalidated();
			case 'disposed':
				return m.settings_permissions_section_disposed();
		}
	}

	function conflictKindText(kind: PermissionsSettingsConflictKind): string {
		switch (kind) {
			case 'policy-changed':
				return m.settings_permissions_section_conflict_policy();
			case 'feature-changed':
				return m.settings_permissions_section_conflict_feature();
			case 'refresh-failed':
				return m.settings_permissions_section_conflict_refresh();
			case 'outcome-unknown':
				return m.settings_permissions_section_conflict_unknown();
		}
	}

	function mutationErrorMessage(cause: unknown): string {
		if (cause instanceof PermissionsSettingsOperationError) {
			if (cause.error) return errorKindText(cause.error.kind);
			if (cause.conflict) return m.settings_permissions_section_save_failed();
		}
		if (cause instanceof Error && cause.message) return cause.message;
		return m.settings_permissions_section_save_failed();
	}

	async function runMutation(action: () => Promise<void>): Promise<void> {
		savedNotice = false;
		targetNotice = null;
		try {
			await action();
			savedNotice = true;
		} catch (cause) {
			savedNotice = false;
			throw new Error(mutationErrorMessage(cause), { cause });
		}
	}

	function handleFeature(
		_base: WorkspaceScriptPolicySnapshot,
		key: AgentCommandSettingKey,
		enabled: boolean,
	): Promise<void> {
		return runMutation(async () => {
			const featureBase = remoteSettings.snapshot?.features.agentCommands;
			if (!featureBase) throw new Error(m.settings_permissions_section_save_failed());
			await workspaceSession.saveFeature({ [key]: enabled }, featureBase);
		});
	}

	function handleEnabled(base: WorkspaceScriptPolicySnapshot, enabled: boolean): Promise<void> {
		return runMutation(() => workspaceSession.setScriptEnabled(enabled, base));
	}

	function handleSaveLocal(base: WorkspaceScriptPolicySnapshot, enabled: boolean): Promise<void> {
		return runMutation(() => workspaceSession.setLocalReads(enabled, base));
	}

	function handleProfileChange(
		base: WorkspaceScriptPolicySnapshot,
		change: ScriptPermissionProfileChange,
	): Promise<void> {
		return runMutation(() => workspaceSession.mutateProfile(change, base));
	}

	function handleApply(
		base: WorkspaceScriptPolicySnapshot,
		rules: ScriptProfileRules,
	): Promise<void> {
		return runMutation(() => workspaceSession.applyWorkspaceDefaults(rules, base));
	}

	function handleSaveCliDefaults(
		base: WorkspaceScriptPolicySnapshot,
		defaults: CliDefaults,
	): Promise<void> {
		return runMutation(() => workspaceSession.saveCliDefaults(defaults, base));
	}

	function onScriptsDirty(value: boolean): void {
		scriptsDirty = value;
	}

	function onExecutorsDirty(value: boolean): void {
		executorsDirty = value;
	}

	function onCliDirty(value: boolean): void {
		cliDirty = value;
	}

	function findScrollPane(element: HTMLElement): HTMLElement | null {
		let current = element.parentElement;
		while (current) {
			if (
				current.classList.contains('overflow-y-auto') ||
				current.classList.contains('overflow-auto')
			) {
				return current;
			}
			const style = getComputedStyle(current);
			if (style.overflowY === 'auto' || style.overflowY === 'scroll') return current;
			current = current.parentElement;
		}
		return null;
	}

	function scrollIntoPane(element: HTMLElement): void {
		const pane = findScrollPane(element);
		if (pane) {
			const navBottom = navElement?.getBoundingClientRect().bottom ?? pane.getBoundingClientRect().top;
			const top = Math.max(0, pane.scrollTop + element.getBoundingClientRect().top - navBottom - 8);
			if (typeof pane.scrollTo === 'function') pane.scrollTo({ top, behavior: 'auto' });
			else pane.scrollTop = top;
			return;
		}
		element.scrollIntoView?.({ block: 'start' });
	}

	function focusAndScroll(element: HTMLElement | null): boolean {
		if (!element) return false;
		scrollIntoPane(element);
		element.focus({ preventScroll: true });
		return true;
	}

	function cliHeading(): HTMLElement | null {
		return (
			rootElement?.querySelector<HTMLElement>(
				'[data-permissions-section="cli"] h2[tabindex="-1"]',
			) ??
			rootElement?.querySelector<HTMLElement>('[data-permissions-section="cli"] h2') ??
			null
		);
	}

	function executorsHeading(): HTMLElement | null {
		return (
			rootElement?.querySelector<HTMLElement>(
				'[data-permissions-section="executors"] h2[tabindex="-1"]',
			) ??
			rootElement?.querySelector<HTMLElement>('[data-permissions-section="executors"] h2') ??
			null
		);
	}

	function findExecutorRow(executorId: string): HTMLElement | null {
		if (!rootElement) return null;
		for (const element of rootElement.querySelectorAll<HTMLElement>('[data-permission-executor]')) {
			if (element.dataset.permissionExecutor === executorId) return element;
		}
		return null;
	}

	function findRuleControl(rule: ScriptPermissionKey): HTMLElement | null {
		const scripts = rootElement?.querySelector<HTMLElement>('[data-permissions-section="scripts"]');
		if (!scripts) return null;
		const field = scripts.querySelector<HTMLElement>(`[data-rule="${rule}"]`);
		const control = Array.from(field?.querySelectorAll('input') ?? []).find(
			(input) => input.checked && !input.disabled,
		);
		if (control) {
			const details = control.closest('details');
			if (details) details.open = true;
			return control;
		}
		return scripts.querySelector<HTMLElement>(
			`[data-permission-installed] [data-profile-rule="${rule}"]`,
		);
	}

	function jumpToSection(section: PermissionSection, event: MouseEvent): void {
		event.preventDefault();
		activeSection = section;
		if (section === 'scripts') focusAndScroll(scriptsHeadingElement);
		else if (section === 'executors') focusAndScroll(executorsHeading());
		else focusAndScroll(cliHeading());
	}

	function focusExecutor(executorId: string): void {
		const row = findExecutorRow(executorId);
		if (row) {
			const toggle = row.querySelector<HTMLButtonElement>('button[aria-expanded]');
			if (toggle?.getAttribute('aria-expanded') === 'false' && !toggle.disabled) {
				toggle.click();
			}
			focusAndScroll(row);
			return;
		}
		focusAndScroll(executorsHeading());
	}

	function reviewRule(_rule: ScriptPermissionKey): void {
		const host = hostPolicies.blocked[0];
		if (host) focusExecutor(host.executorId);
		else focusAndScroll(executorsHeading());
	}

	function reviewUnknown(): void {
		const host = hostPolicies.unknown[0];
		if (host) focusExecutor(host.executorId);
		else focusAndScroll(executorsHeading());
	}

	function targetIsCurrent(token: number, authToken: string | null): boolean {
		return (
			mounted &&
			appShell.showSettings &&
			appShell.settingsTab === 'permissions' &&
			appShell.permissionTarget?.token === token &&
			getAuthToken() === authToken &&
			workspaceSession.snapshot !== null
		);
	}

	async function applyPermissionTarget(
		target: PermissionSettingsTarget & { token: number },
	): Promise<void> {
		const token = target.token;
		const authToken = getAuthToken();
		const finish = () => {
			if (applyingToken === token) applyingToken = null;
		};
		const abort = () => {
			if (applyingToken === token) applyingToken = null;
			focusRule = undefined;
			if (appShell.permissionTarget?.token === token) appShell.consumePermissionTarget(token);
		};
		if (!targetIsCurrent(token, authToken)) {
			abort();
			return;
		}
		targetNotice = null;
		const ruleKey = target.section === 'scripts' ? target.ruleKey : undefined;
		if (ruleKey) {
			if (focusRule === ruleKey) {
				focusRule = undefined;
				await tick();
				if (!targetIsCurrent(token, authToken)) {
					abort();
					return;
				}
			}
			focusRule = ruleKey;
		}
		await tick();
		if (!targetIsCurrent(token, authToken)) {
			abort();
			return;
		}
		activeSection = target.section;
		if (target.section === 'scripts') {
			if (ruleKey) {
				const control = findRuleControl(ruleKey);
				if (control) focusAndScroll(control);
				else focusAndScroll(scriptsHeadingElement);
			} else {
				const master = rootElement?.querySelector<HTMLElement>('[data-permission-master]') ?? null;
				if (!focusAndScroll(master)) focusAndScroll(scriptsHeadingElement);
			}
		} else if (target.section === 'executors') {
			const row = target.executorId ? findExecutorRow(target.executorId) : null;
			if (row) {
				const toggle = row.querySelector<HTMLButtonElement>('button[aria-expanded]');
				if (toggle?.getAttribute('aria-expanded') === 'false' && !toggle.disabled) {
					toggle.click();
					await tick();
					if (!targetIsCurrent(token, authToken)) {
						abort();
						return;
					}
				}
				focusAndScroll(findExecutorRow(target.executorId ?? '') ?? row);
			} else {
				if (target.executorId) {
					targetNotice = m.settings_permissions_section_target_missing();
				}
				focusAndScroll(executorsHeading());
			}
		} else {
			focusAndScroll(cliHeading());
		}
		appShell.consumePermissionTarget(token);
		finish();
		if (ruleKey) {
			await tick();
			if (focusRule === ruleKey) focusRule = undefined;
		}
	}
</script>

<div bind:this={rootElement} class="min-w-0 space-y-4">
	<nav
		bind:this={navElement}
		aria-label={m.settings_permissions_section_navigation()}
		class="sticky top-0 z-20 -mx-3 -mt-3 flex min-w-0 flex-wrap items-center gap-1 border-b border-border bg-background px-3 py-1.5 sm:-mx-6 sm:-mt-6 sm:px-6"
	>
		{#each navigation as item (item.section)}
			<a
				href={`#permissions-section-${item.section}`}
				aria-current={activeSection === item.section ? 'location' : undefined}
				class="inline-flex min-h-11 items-center rounded-md px-2 text-sm font-medium text-muted-foreground hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-[current=location]:bg-muted aria-[current=location]:text-foreground"
				onclick={(event) => jumpToSection(item.section, event)}
			>
				{item.label}
			</a>
		{/each}
	</nav>

	<div
		class={statusText || workspaceSession.conflict
			? 'flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/50 px-3 py-2 text-sm'
			: 'sr-only'}
	>
		<span role="status" aria-live="polite" aria-atomic="true" class="min-w-0 break-words">
			{statusText}
		</span>
		{#if workspaceSession.conflict}
			<Button
				type="button"
				variant="outline"
				size="sm"
				disabled={workspaceSession.loading}
				onclick={() => void workspaceSession.refresh()}
			>
				{m.settings_permissions_section_review()}
			</Button>
		{/if}
	</div>

	{#if topError}
		<div
			role="alert"
			class="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border border-status-error-border bg-status-error px-3 py-2 text-sm text-status-error-foreground"
		>
			<span class="min-w-0 break-words">{errorKindText(topError.kind)}</span>
			{#if topError.kind === 'load-failed'}
				<Button
					type="button"
					variant="outline"
					size="sm"
					disabled={workspaceSession.loading}
					onclick={() => void workspaceSession.refresh()}
				>
					{m.common_retry()}
				</Button>
			{/if}
		</div>
	{/if}

	{#if snapshot}
		{#if hostPolicies.blocked.length > 0 || hostPolicies.unknown.length > 0}
			<div
				class="flex min-w-0 items-start gap-2 rounded-md border border-status-warning-border bg-status-warning/20 px-3 py-2 text-sm"
			>
				<CircleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
				<div class="grid min-w-0 gap-2">
					{#if hostPolicies.blocked.length > 0}
						<p class="min-w-0 break-words">
							{m.settings_permissions_section_blocked_hosts({
								count: hostPolicies.blocked.length,
							})}
						</p>
						<div class="flex min-w-0 flex-wrap gap-2">
							{#each hostPolicies.blocked as host (host.executorId)}
								<Button
									type="button"
									variant="outline"
									size="sm"
									class="min-h-11 sm:min-h-9"
									onclick={() => focusExecutor(host.executorId)}
								>
									{m.settings_permissions_section_review_host({ host: host.label })}
								</Button>
							{/each}
						</div>
					{/if}
					{#if hostPolicies.unknown.length > 0}
						<p class="min-w-0 break-words">
							{m.settings_permissions_section_unknown_policies({
								count: hostPolicies.unknown.length,
							})}
						</p>
						<Button
							type="button"
							variant="outline"
							size="sm"
							class="min-h-11 justify-self-start sm:min-h-9"
							onclick={reviewUnknown}
						>
							{m.settings_permissions_section_review_unknown()}
						</Button>
					{/if}
				</div>
			</div>
		{/if}

		<section
			id="permissions-section-scripts"
			data-permissions-section="scripts"
			aria-labelledby={`${id}-scripts-title`}
			class="min-w-0 scroll-mt-20 space-y-3"
		>
			<div class="min-w-0 space-y-1">
				<h2
					id={`${id}-scripts-title`}
					bind:this={scriptsHeadingElement}
					tabindex="-1"
					class="scroll-mt-20 text-base font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				>
					{m.settings_permissions_section_scripts_title()}
				</h2>
			</div>
			<AgentCommandsSettingsCard
				{snapshot}
				disabled={workspaceSession.saving}
				onFeature={handleFeature}
				onEnabled={handleEnabled}
			/>
			<ScriptProfilesEditor
				reviewRequired={workspaceSession.conflict !== null}
				{snapshot}
				disabled={workspaceSession.saving}
				{focusRule}
				{reviewRules}
				onReviewRule={reviewRule}
				onDirty={onScriptsDirty}
				onProfileChange={handleProfileChange}
				onApply={handleApply}
			/>
		</section>

		<section
			id="permissions-section-executors"
			data-permissions-section="executors"
			aria-labelledby={`${id}-executors-title`}
			class="min-w-0 scroll-mt-20 space-y-3"
		>
			<div class="min-w-0 space-y-1">
				<h2
					id={`${id}-executors-title`}
					tabindex="-1"
					class="scroll-mt-20 text-base font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				>
					{m.settings_permissions_section_executors_title()}
				</h2>
				<p class="text-xs text-muted-foreground">
					{m.settings_permissions_section_executors_reads_description()}
				</p>
				<p class="text-xs text-muted-foreground">
					{m.settings_permissions_section_executors_cli_description()}
				</p>
			</div>
			{#if executors.error !== null}
				<div
					role="alert"
					class="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border border-status-error-border bg-status-error px-3 py-2 text-sm text-status-error-foreground"
				>
					<span class="min-w-0 break-words">
						{executors.hasSnapshot
							? m.settings_permissions_enumeration_refresh_failed()
							: m.settings_permissions_enumeration_load_failed()}
					</span>
					<Button
						type="button"
						variant="outline"
						size="sm"
						disabled={executors.loading}
						onclick={() => void executors.refresh()}
					>
						{m.common_retry()}
					</Button>
				</div>
			{/if}
			<ExecutorPermissionsTable
				session={executorSession}
				{snapshot}
				{localReady}
				disabled={workspaceSession.saving}
				cliDefaultsBlock={workspaceSession.conflict
					? conflictKindText(workspaceSession.conflict.kind)
					: workspaceSession.loading
						? m.settings_permissions_section_loading()
						: topError?.kind === 'load-failed'
							? errorKindText(topError.kind)
							: null}
				onSaveLocal={handleSaveLocal}
				onDirty={onExecutorsDirty}
			/>
		</section>

		<div id="permissions-section-cli" class="min-w-0 scroll-mt-20">
			<CliDefaultsEditor
				{snapshot}
				disabled={workspaceSession.saving}
				onDirty={onCliDirty}
				onSave={handleSaveCliDefaults}
			/>
		</div>
	{/if}
</div>
