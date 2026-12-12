<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import type {
		SetWorkspaceScriptPermissionsRequest,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { getWorkspaceScriptPolicy, setWorkspaceScriptPermissions } from '$lib/api/script-permissions';
	import { getRemoteSettings } from '$lib/context';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import CliDefaultsEditor from './CliDefaultsEditor.svelte';
	import ScriptDefaultsEditor from './ScriptDefaultsEditor.svelte';

	let { kind, legacyCategories }: { kind: 'scripts' | 'cli'; legacyCategories?: Snippet } = $props();
	const settings = getRemoteSettings();
	const lifetime = new AbortController();
	let snapshot = $state.raw<WorkspaceScriptPolicySnapshot>();
	let loadError = $state<string | null>(null);
	let loading = $state(false);
	let expanded = $state(false);
	let requestedVersion: number | undefined;

	async function load(): Promise<void> {
		if (loading || lifetime.signal.aborted) return;
		requestedVersion = settings.snapshot?.version;
		loading = true;
		loadError = null;
		try {
			const policy = await getWorkspaceScriptPolicy(lifetime.signal);
			if (!lifetime.signal.aborted) snapshot = policy;
		} catch (error) {
			if (!lifetime.signal.aborted) {
				loadError = error instanceof Error ? error.message : m.script_permissions_workspace_settings_unavailable();
			}
		} finally {
			if (!lifetime.signal.aborted) loading = false;
		}
	}

	onMount(() => {
		void load();
		return () => lifetime.abort();
	});

	$effect(() => {
		const version = settings.snapshot?.version;
		if (legacyCategories && snapshot && !expanded && !loading && !loadError
			&& version !== requestedVersion) {
			void load();
		}
	});

	async function save(
		changes: Partial<Omit<SetWorkspaceScriptPermissionsRequest, 'policyRevision'>>,
	): Promise<void> {
		if (!snapshot) throw new Error(m.script_permissions_workspace_settings_unavailable());
		const { policyRevision, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults } = snapshot;
		lifetime.signal.throwIfAborted();
		const result = await setWorkspaceScriptPermissions({
			policyRevision, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults, ...changes,
			...(kind === 'scripts' ? { configureScriptPolicy: true } : {}),
		}, lifetime.signal);
		lifetime.signal.throwIfAborted();
		snapshot = result;
		void settings.refreshLatest().catch(() => undefined);
	}
</script>

{#if loadError}
	<p role="alert" class="wrap-anywhere text-sm text-destructive">{loadError}</p>
	<Button type="button" variant="outline" onclick={() => void load()}>{m.chat_feed_retry()}</Button>
{:else if !snapshot}
	<p role="status" class="text-sm">{m.common_loading()}</p>
{:else if kind === 'scripts'}
	{#if !snapshot.scriptPolicyConfigured && !expanded}
		{@render legacyCategories?.()}
	{/if}
	<details bind:open={expanded}>
		<summary class="cursor-pointer text-sm font-medium">{m.script_permissions_global_defaults()}</summary>
		{#if expanded && !loading}
			<ScriptDefaultsEditor
				rules={snapshot.scriptDefaults}
				limits={snapshot.localScriptLimits}
				enabled={snapshot.scriptsEnabled}
				migrating={!snapshot.scriptPolicyConfigured}
				onSave={(scriptDefaults, localScriptLimits, scriptsEnabled) =>
					save({ scriptDefaults, localScriptLimits, scriptsEnabled })}
			/>
		{/if}
	</details>
{:else}
	<CliDefaultsEditor defaults={snapshot.cliDefaults} onSave={(cliDefaults) => save({ cliDefaults })} />
{/if}
