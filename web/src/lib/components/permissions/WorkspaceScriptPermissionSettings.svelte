<script lang="ts">
	import { onMount } from 'svelte';
	import type {
		SetWorkspaceScriptPermissionsRequest,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { ApiError } from '$lib/api/client.js';
	import { getWorkspaceScriptPolicy, setWorkspaceScriptPermissions } from '$lib/api/script-permissions';
	import { getRemoteSettings } from '$lib/context';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import CliDefaultsEditor from './CliDefaultsEditor.svelte';
	import ScriptDefaultsEditor from './ScriptDefaultsEditor.svelte';

	let { kind, onConfigured }: { kind: 'scripts' | 'cli'; onConfigured?: () => void } = $props();
	const settings = getRemoteSettings();
	const lifetime = new AbortController();
	let snapshot = $state.raw<WorkspaceScriptPolicySnapshot>();
	let loadError = $state<string | null>(null);
	let loading = $state(false);

	async function load(): Promise<void> {
		if (loading || lifetime.signal.aborted) return;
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

	let refreshRequired = false;

	function applySnapshot(result: WorkspaceScriptPolicySnapshot): void {
		lifetime.signal.throwIfAborted();
		snapshot = result;
		if (result.scriptPolicyConfigured) onConfigured?.();
		void settings.refreshLatest().catch(() => undefined);
	}

	async function refreshConflict(): Promise<never> {
		refreshRequired = true;
		applySnapshot(await getWorkspaceScriptPolicy(lifetime.signal));
		refreshRequired = false;
		throw new Error(m.script_permissions_workspace_changed());
	}

	async function save(
		changes: Partial<Omit<SetWorkspaceScriptPermissionsRequest, 'policyRevision'>>,
	): Promise<void> {
		if (!snapshot) throw new Error(m.script_permissions_workspace_settings_unavailable());
		if (refreshRequired) return refreshConflict();
		const { policyRevision, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults } = snapshot;
		lifetime.signal.throwIfAborted();
		const result = await setWorkspaceScriptPermissions({
			policyRevision, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults, ...changes,
			...(kind === 'scripts' ? { configureScriptPolicy: true } : {}),
		}, lifetime.signal).catch((error: unknown) => {
			if (error instanceof ApiError && error.status === 409 && !lifetime.signal.aborted) {
				return refreshConflict();
			}
			throw error;
		});
		applySnapshot(result);
	}
</script>

{#if loadError}
	<p role="alert" class="wrap-anywhere text-sm text-destructive">{loadError}</p>
	<Button type="button" variant="outline" onclick={() => void load()}>{m.chat_feed_retry()}</Button>
{:else if !snapshot}
	<p role="status" class="text-sm">{m.common_loading()}</p>
{:else if kind === 'scripts'}
	<ScriptDefaultsEditor
		rules={snapshot.scriptDefaults}
		limits={snapshot.localScriptLimits}
		enabled={snapshot.scriptsEnabled}
		initialSetup={!snapshot.scriptPolicyConfigured}
		onSave={(scriptDefaults, localScriptLimits, scriptsEnabled) =>
			save({ scriptDefaults, localScriptLimits, scriptsEnabled })}
	/>
{:else}
	<CliDefaultsEditor defaults={snapshot.cliDefaults} onSave={(cliDefaults) => save({ cliDefaults })} />
{/if}
