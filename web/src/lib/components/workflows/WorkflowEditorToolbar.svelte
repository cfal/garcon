<script lang="ts">
	import { untrack } from 'svelte';
	import CheckCheck from '@lucide/svelte/icons/check-check';
	import Copy from '@lucide/svelte/icons/copy';
	import Download from '@lucide/svelte/icons/download';
	import Play from '@lucide/svelte/icons/play';
	import Rocket from '@lucide/svelte/icons/rocket';
	import Save from '@lucide/svelte/icons/save';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowDefinition, WorkflowRun } from '$shared/workflow-types';
	import { getNotifications, getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import {
		WorkflowDefinitionBrowser,
		type WorkflowPreparedRevision,
	} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkflowPublishedLink } from '$lib/workflows/drafts/workflow-draft-storage.js';
	import { downloadWorkflowSourceFile } from '$lib/workflows/source/workflow-source-file.js';
	import {
		workflowEditorSurface,
		workflowRunSurface,
		type WorkspaceWindowId,
	} from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowLaunchDialog from './WorkflowLaunchDialog.svelte';
	import WorkflowSaveDialog from './WorkflowSaveDialog.svelte';
	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';

	let {
		session,
		presentation,
		visible,
	}: {
		session: WorkflowDraftSession;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	type LaunchOrigin = {
		readonly token: number;
		readonly epoch: number;
		readonly session: WorkflowDraftSession;
		readonly presentation: WorkspaceWindowId | 'mobile';
	};
	type LaunchSurface = {
		readonly origin: LaunchOrigin;
		readonly onstarted: (run: WorkflowRun) => void;
	};
	type EditorSnapshot = {
		readonly title: string;
		readonly bufferVersion: number;
		readonly manifest: {
			readonly executorId: string;
			readonly projectPath: string;
			readonly rootPath: string | null;
			readonly entry: string;
			readonly helpers: readonly string[];
			readonly revision: number;
			readonly captureEpoch: number;
			readonly capturedDigest: string | null;
			readonly capturing: boolean;
			readonly stale: boolean;
		} | null;
	};
	const MAX_DEFINITION_REVISION_PAGES = 1000;
	let dialog = $state<'save' | 'launch' | null>(null);
	let draftLaunch = $state.raw<LaunchSurface | null>(null);
	let saveAsCopy = $state(false);
	let runAfterSave = $state(false);
	let runChoice = $state(false);
	let preparing = $state(false);
	let prepareError = $state<string | null>(null);
	let prepareUnavailable = $state(false);
	let prepareInvalid = $state(false);
	let prepareChanged = $state(false);
	let notice = $state<'not-launched' | null>(null);
	let staleHead = $state.raw<{
		readonly linked: WorkflowDefinition;
		readonly latest: WorkflowDefinition;
		readonly prepared: WorkflowPreparedRevision;
	} | null>(null);
	let savedLaunch = $state.raw<{
		readonly prepared: WorkflowPreparedRevision;
		readonly earlier: boolean;
		readonly surface: LaunchSurface;
	} | null>(null);
	let browser: WorkflowDefinitionBrowser | null = null;
	let prepareToken = 0;
	let launchToken = 0;
	let disposed = false;
	let lastEpoch = untrack(() => workflows.ownerEpoch);
	let lastSession = untrack(() => session);
	const validation = $derived(session.validation);
	const current = $derived(validation.isCurrent(session.bundle));
	const errorCount = $derived(validation.errorCount);
	const warningCount = $derived(validation.diagnostics.length - errorCount);
	const manifest = $derived(session.manifest);
	const cleanLinked = $derived(session.published !== null && !session.hasUnsavedChanges);
	const saveStatus = $derived.by(() => {
		if (session.publishing) return m.workflow_editor_action_saving();
		if (!session.published) return m.workflow_editor_action_not_saved();
		if (session.hasUnsavedChanges) return m.workflow_editor_action_unsaved();
		return m.workflow_editor_action_saved_workspace();
	});
	const canRun = $derived(
		!session.publishing &&
			session.publishReceipt.pending === null &&
			(session.published !== null || session.canSave || session.canLaunch),
	);
	const statusText = $derived.by(() => {
		if (manifest) {
			if (manifest.capturing) return m.workflow_capture_running();
			if (!manifest.bundle) {
				return manifest.failure
					? m.workflow_validation_capture_failed()
					: m.workflow_validation_not_captured();
			}
			if (manifest.stale) return m.workflow_capture_stale();
		}
		if (validation.status === 'failed') return m.workflow_validation_failed();
		if (validation.status === 'pending') return m.workflow_validation_checking();
		if (!current) return m.workflow_validation_not_checked();
		if (errorCount > 0) return m.workflow_validation_errors({ count: errorCount });
		if (warningCount > 0) return m.workflow_validation_warnings({ count: warningCount });
		return m.workflow_validation_ok();
	});

	$effect(() => {
		const epoch = workflows.ownerEpoch;
		if (epoch !== lastEpoch) {
			lastEpoch = epoch;
			resetDialogs();
		}
	});

	$effect(() => {
		if (session !== lastSession) {
			lastSession = session;
			resetDialogs();
		}
	});

	$effect(() => {
		if (!visible) resetDialogs();
	});

	$effect(() => () => {
		disposed = true;
		cancelPreparation();
	});

	function cancelPreparation(): void {
		prepareToken += 1;
		launchToken += 1;
		draftLaunch = null;
		browser?.dispose();
		browser = null;
		preparing = false;
	}

	function resetDialogs(): void {
		dialog = null;
		saveAsCopy = false;
		runAfterSave = false;
		runChoice = false;
		savedLaunch = null;
		staleHead = null;
		prepareError = null;
		prepareUnavailable = false;
		prepareInvalid = false;
		prepareChanged = false;
		notice = null;
		cancelPreparation();
	}

	function clearLaunchAttempt(): void {
		cancelPreparation();
		savedLaunch = null;
		staleHead = null;
		prepareError = null;
		prepareUnavailable = false;
		prepareInvalid = false;
		prepareChanged = false;
		notice = null;
	}

	function createLaunchSurface(): LaunchSurface {
		launchToken += 1;
		const origin: LaunchOrigin = {
			token: launchToken,
			epoch: workflows.ownerEpoch,
			session,
			presentation,
		};
		return {
			origin,
			onstarted: (run) => startedRun(run, origin),
		};
	}

	function editorOriginCurrent(origin: LaunchOrigin): boolean {
		return (
			!disposed &&
			visible &&
			session === origin.session &&
			presentation === origin.presentation &&
			workflows.ownerReady &&
			workflows.ownerEpoch === origin.epoch &&
			workflows.draft(origin.session.id) === origin.session
		);
	}

	function launchOriginCurrent(origin: LaunchOrigin): boolean {
		return origin.token === launchToken && editorOriginCurrent(origin);
	}

	function openSaveDialog(asCopy: boolean, run: boolean): void {
		if (!session.canSave || session.publishing) return;
		if (!asCopy && !run && cleanLinked) return;
		clearLaunchAttempt();
		saveAsCopy = asCopy;
		runAfterSave = run;
		dialog = 'save';
	}

	function saveDraft(): void {
		openSaveDialog(false, false);
	}

	function saveCopy(): void {
		openSaveDialog(true, false);
	}

	function openSaveAndRun(): void {
		runChoice = false;
		openSaveDialog(false, true);
	}

	function beginDraftLaunch(): void {
		clearLaunchAttempt();
		draftLaunch = createLaunchSurface();
		dialog = 'launch';
	}

	function openTestDraft(): void {
		if (!session.canLaunch) return;
		beginDraftLaunch();
	}

	function startDraftLaunch(): void {
		runChoice = false;
		beginDraftLaunch();
	}

	function startRun(): void {
		if (!canRun || preparing) return;
		clearLaunchAttempt();
		if (!session.published || session.hasUnsavedChanges) {
			runChoice = true;
			return;
		}
		void prepareSavedLaunch(session.published, false);
	}

	function definitionSaved(definition: WorkflowDefinition, currentResult: boolean): void {
		const shouldRun = runAfterSave;
		runAfterSave = false;
		dialog = null;
		if (!shouldRun) return;
		if (!currentResult) {
			notice = 'not-launched';
			return;
		}
		void prepareSavedLaunch(definition, false);
	}

	function sameDefinition(link: WorkflowPublishedLink, definition: WorkflowPublishedLink): boolean {
		return (
			link.definitionId === definition.definitionId &&
			link.revision === definition.revision &&
			link.bundleDigest === definition.bundleDigest
		);
	}

	function stillCurrent(
		epoch: number,
		target: WorkflowDraftSession,
		windowId: WorkspaceWindowId | 'mobile',
	): boolean {
		return (
			!disposed &&
			session === target &&
			presentation === windowId &&
			visible &&
			workflows.ownerReady &&
			workflows.ownerEpoch === epoch &&
			workflows.draft(target.id) === target
		);
	}

	function launchAuthorityCurrent(
		epoch: number,
		target: WorkflowDraftSession,
		windowId: WorkspaceWindowId | 'mobile',
	): boolean {
		return (
			stillCurrent(epoch, target, windowId) &&
			!target.publishing &&
			target.publishReceipt.pending === null &&
			target.published !== null
		);
	}

	function verifiedPreparation(
		currentBrowser: WorkflowDefinitionBrowser,
		definition: WorkflowDefinition,
	): WorkflowPreparedRevision | null {
		if (!currentBrowser.ready || currentBrowser.preparing) return null;
		const prepared = currentBrowser.prepared;
		if (!prepared) return null;
		const revision = prepared.revision;
		if (
			revision.definitionId !== definition.definitionId ||
			revision.revision !== definition.revision ||
			revision.bundleDigest !== definition.bundleDigest
		) {
			return null;
		}
		if (
			!prepared.program ||
			prepared.diagnostics.some((diagnostic) => diagnostic.severity === 'error')
		) {
			return null;
		}
		return prepared;
	}

	async function locatePinnedRevision(
		currentBrowser: WorkflowDefinitionBrowser,
		definition: WorkflowPublishedLink,
		latest: WorkflowDefinition,
		current: () => boolean,
	): Promise<WorkflowDefinition | null> {
		const match = () =>
			currentBrowser.revisions.find((revision) => sameDefinition(definition, revision)) ??
			(sameDefinition(definition, latest) ? latest : null);
		let found = match();
		const seenCursors = new Set<string>();
		let pages = 0;
		while (!found && currentBrowser.revisionsCursor && !currentBrowser.error) {
			const cursor = currentBrowser.revisionsCursor;
			if (
				typeof cursor !== 'string' ||
				cursor.trim().length === 0 ||
				seenCursors.has(cursor) ||
				pages >= MAX_DEFINITION_REVISION_PAGES
			) {
				break;
			}
			seenCursors.add(cursor);
			pages += 1;
			const previousLength = currentBrowser.revisions.length;
			await currentBrowser.loadMoreRevisions();
			if (!current()) return null;
			if (currentBrowser.error) throw new Error(currentBrowser.error);
			found = match();
			if (
				!found &&
				currentBrowser.revisionsCursor === cursor &&
				currentBrowser.revisions.length === previousLength
			) {
				break;
			}
		}
		return found;
	}

	function manifestSnapshot(
		manifest: NonNullable<WorkflowDraftSession['manifest']>,
	): EditorSnapshot['manifest'] {
		return {
			executorId: manifest.executorId,
			projectPath: manifest.projectPath,
			rootPath: manifest.rootPath,
			entry: manifest.entry,
			helpers: [...manifest.helpers],
			revision: manifest.revision,
			captureEpoch: manifest.captureEpoch,
			capturedDigest: manifest.captured?.bundleDigest ?? null,
			capturing: manifest.capturing,
			stale: manifest.stale,
		};
	}

	function editorSnapshot(target: WorkflowDraftSession): EditorSnapshot {
		const manifest = target.manifest;
		return {
			title: target.title,
			bufferVersion: target.source.bufferVersion,
			manifest: manifest ? manifestSnapshot(manifest) : null,
		};
	}

	function sameManifestSnapshot(
		left: EditorSnapshot['manifest'],
		right: EditorSnapshot['manifest'],
	): boolean {
		if (left === null || right === null) return left === right;
		return (
			left.executorId === right.executorId &&
			left.projectPath === right.projectPath &&
			left.rootPath === right.rootPath &&
			left.entry === right.entry &&
			left.helpers.length === right.helpers.length &&
			left.helpers.every((path, index) => path === right.helpers[index]) &&
			left.revision === right.revision &&
			left.captureEpoch === right.captureEpoch &&
			left.capturedDigest === right.capturedDigest &&
			left.capturing === right.capturing &&
			left.stale === right.stale
		);
	}

	function editorReady(target: WorkflowDraftSession): boolean {
		const manifest = target.manifest;
		return !manifest || (!manifest.capturing && !manifest.stale);
	}

	function editorIntentCurrent(target: WorkflowDraftSession, captured: EditorSnapshot): boolean {
		if (!editorReady(target)) return false;
		const current = editorSnapshot(target);
		return (
			current.title === captured.title &&
			current.bufferVersion === captured.bufferVersion &&
			sameManifestSnapshot(current.manifest, captured.manifest)
		);
	}

	async function prepareSavedLaunch(
		definition: WorkflowPublishedLink,
		earlierRequested: boolean,
	): Promise<void> {
		const target = session;
		const windowId = presentation;
		if (
			!workflows.ownerReady ||
			!visible ||
			target.publishing ||
			target.publishReceipt.pending !== null
		) {
			return;
		}
		const epoch = workflows.ownerEpoch;
		const linked = target.published;
		if (!linked || !sameDefinition(linked, definition) || !stillCurrent(epoch, target, windowId)) {
			return;
		}
		cancelPreparation();
		const token = prepareToken;
		prepareError = null;
		prepareUnavailable = false;
		prepareInvalid = false;
		prepareChanged = false;
		staleHead = null;
		savedLaunch = null;
		notice = null;
		if (!editorReady(target)) {
			prepareChanged = true;
			return;
		}
		const snapshot = editorSnapshot(target);
		const currentBrowser = new WorkflowDefinitionBrowser(workflowDefinitionApi);
		browser = currentBrowser;
		preparing = true;
		const stillPrepared = () => token === prepareToken && stillCurrent(epoch, target, windowId);
		try {
			await currentBrowser.selectDefinition(definition.definitionId, { prepareHead: false });
			if (!stillPrepared()) return;
			const latest = currentBrowser.selectedDefinition;
			if (!latest || latest.definitionId !== definition.definitionId) {
				if (currentBrowser.error) throw new Error(currentBrowser.error);
				prepareUnavailable = true;
				return;
			}
			const pinned = await locatePinnedRevision(currentBrowser, definition, latest, stillPrepared);
			if (!stillPrepared()) return;
			if (!pinned) {
				if (currentBrowser.error) throw new Error(currentBrowser.error);
				prepareUnavailable = true;
				return;
			}
			const targetRevision = earlierRequested ? pinned : latest;
			await currentBrowser.selectRevision(targetRevision);
			if (!stillPrepared() || !launchAuthorityCurrent(epoch, target, windowId)) return;
			const currentLinked = target.published;
			if (!currentLinked || !sameDefinition(currentLinked, pinned)) return;
			if (!editorIntentCurrent(target, snapshot)) {
				prepareChanged = true;
				return;
			}
			if (!earlierRequested && (target.hasUnsavedChanges || !target.canLaunch)) {
				prepareChanged = true;
				return;
			}
			const prepared = verifiedPreparation(currentBrowser, targetRevision);
			if (!prepared) {
				if (currentBrowser.error) throw new Error(currentBrowser.error);
				prepareInvalid = true;
				return;
			}
			const headChanged =
				latest.revision !== pinned.revision || latest.bundleDigest !== pinned.bundleDigest;
			if (!earlierRequested && headChanged) {
				staleHead = { linked: pinned, latest, prepared };
				return;
			}
			savedLaunch = {
				prepared,
				earlier: earlierRequested && headChanged,
				surface: createLaunchSurface(),
			};
		} catch (error) {
			if (stillPrepared()) {
				prepareError = error instanceof Error ? error.message : String(error);
			}
		} finally {
			if (token === prepareToken) preparing = false;
		}
	}

	async function reloadLatest(): Promise<void> {
		const stale = staleHead;
		if (!stale || !workflows.ownerReady || !visible) return;
		const target = session;
		const epoch = workflows.ownerEpoch;
		const windowId = presentation;
		if (!stillCurrent(epoch, target, windowId)) return;
		const prepared = stale.prepared;
		if (
			prepared.revision.definitionId !== stale.latest.definitionId ||
			prepared.revision.revision !== stale.latest.revision ||
			prepared.revision.bundleDigest !== stale.latest.bundleDigest
		) {
			return;
		}
		const next = workflows.createDraftFromDefinition(stale.latest, prepared.bundle);
		clearLaunchAttempt();
		const openWindowId = windowId === 'mobile' ? undefined : windowId;
		try {
			await workspace.openWorkflowSurface(workflowEditorSurface(next.id), openWindowId);
		} catch (error) {
			if (!stillCurrent(epoch, target, windowId)) return;
			notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
		}
	}

	function runEarlierSave(): void {
		const linked = staleHead?.linked ?? null;
		if (!linked) return;
		staleHead = null;
		void prepareSavedLaunch(linked, true);
	}

	function startedRun(run: WorkflowRun, origin: LaunchOrigin): void {
		if (!launchOriginCurrent(origin)) return;
		launchToken += 1;
		const attemptToken = launchToken;
		dialog = null;
		draftLaunch = null;
		runChoice = false;
		savedLaunch = null;
		notice = null;
		workflows.openRun(run.runId);
		void workflows.showLatestRuns();
		const windowId = origin.presentation === 'mobile' ? undefined : origin.presentation;
		void workspace.openWorkflowSurface(workflowRunSurface(run.runId), windowId).catch((error) => {
			if (!editorOriginCurrent(origin) || launchToken !== attemptToken) return;
			notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
		});
	}

	function launchInputs() {
		return session.scenario.inputsFor(session.validation.result?.response.program?.inputs ?? null);
	}
</script>

<div
	class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-1.5"
	data-workflow-editor-toolbar
>
	<input
		class="workflow-input text-base min-w-0 max-w-64 flex-1"
		aria-label={m.workflow_name_label()}
		placeholder={validation.result?.response.program?.name || m.workflow_untitled()}
		value={session.title}
		oninput={(event) => session.setTitle(event.currentTarget.value)}
	/>
	<span
		class="text-xs"
		class:text-destructive={errorCount > 0 || validation.status === 'failed' || manifest?.failure}
		class:text-muted-foreground={errorCount === 0 &&
			validation.status !== 'failed' &&
			!manifest?.failure}
		role="status"
		data-workflow-validation-status
	>
		{statusText}
	</span>
	<span class="text-xs text-muted-foreground" data-workflow-save-status>{saveStatus}</span>
	{#if !session.persistFailed && !session.persistPending}
		<span class="text-xs text-muted-foreground" data-workflow-draft-status>
			{m.workflow_editor_action_saved_device()}
		</span>
	{/if}
	{#if preparing}
		<span class="text-xs text-muted-foreground" role="status" data-workflow-preparing>
			{m.workflow_editor_action_preparing()}
		</span>
	{/if}
	{#if validation.status === 'failed' && validation.error}
		<span class="sr-only">{validation.error}</span>
	{/if}
	{#if session.persistFailed}
		<span role="alert" class="text-xs text-destructive" data-workflow-persist-failed>
			{session.persistResult === 'conflict'
				? m.workflow_persist_conflict()
				: m.workflow_persist_failed()}
		</span>
	{/if}
	<div class="ml-auto flex flex-wrap items-center gap-1.5">
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canCheck}
			onclick={() => session.checkNow()}
		>
			<CheckCheck class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_validate()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canCheck}
			title={session.canCheck ? m.workflow_export() : m.workflow_export_recapture()}
			onclick={() => downloadWorkflowSourceFile(session.bundle, session.displayName)}
			data-workflow-export
		>
			<Download class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_export()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canSave || session.publishing}
			onclick={saveDraft}
			data-workflow-save
		>
			<Save class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_editor_action_save()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canSave || session.publishing}
			onclick={saveCopy}
			data-workflow-save-copy-button
		>
			<Copy class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_editor_action_save_copy()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!canRun || preparing}
			onclick={startRun}
			data-workflow-run
		>
			<Play class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_editor_action_run()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canLaunch}
			title={m.workflow_test_draft_title()}
			onclick={openTestDraft}
			data-workflow-test-draft
		>
			<Rocket class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_editor_action_test_draft()}
		</button>
	</div>
</div>

{#if staleHead}
	<div
		class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-1.5 text-xs"
		role="status"
		data-workflow-stale-head
	>
		<span class="min-w-0 flex-1">{m.workflow_editor_action_stale_head()}</span>
		<button
			type="button"
			class="workflow-button"
			onclick={() => void reloadLatest()}
			data-workflow-reload-latest
		>
			{m.workflow_editor_action_reload_latest()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canSave || session.publishing}
			onclick={() => openSaveDialog(true, false)}
			data-workflow-stale-save-copy
		>
			{m.workflow_editor_action_save_copy()}
		</button>
		<button
			type="button"
			class="workflow-button"
			onclick={runEarlierSave}
			data-workflow-run-this-save
		>
			{m.workflow_editor_action_run_this_save()}
		</button>
		<button
			type="button"
			class="workflow-button"
			onclick={() => (staleHead = null)}
			data-workflow-dismiss-stale
		>
			{m.workflow_dismiss()}
		</button>
	</div>
{/if}

{#if prepareError}
	<p
		role="alert"
		class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
		data-workflow-prepare-error
	>
		{m.workflow_editor_action_prepare_failed({ detail: prepareError })}
	</p>
{:else if prepareUnavailable}
	<p
		role="alert"
		class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
		data-workflow-prepare-error
	>
		{m.workflow_editor_action_prepare_unavailable()}
	</p>
{:else if prepareInvalid}
	<p
		role="alert"
		class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
		data-workflow-prepare-error
	>
		{m.workflow_editor_action_prepare_invalid()}
	</p>
{:else if prepareChanged}
	<p
		role="alert"
		class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
		data-workflow-prepare-error
	>
		{m.workflow_editor_action_prepare_changed()}
	</p>
{/if}

{#if notice === 'not-launched'}
	<p
		role="alert"
		class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-status-warning-foreground"
		data-workflow-run-not-current
	>
		{m.workflow_editor_action_not_launched()}
	</p>
{/if}

{#if visible && runChoice}
	<Dialog.Root
		open
		onOpenChange={(open) => {
			if (!open) runChoice = false;
		}}
	>
		<Dialog.Content class="sm:max-w-md" data-workflow-run-choice>
			<Dialog.Header>
				<Dialog.Title>{m.workflow_editor_action_run_dirty_title()}</Dialog.Title>
				<Dialog.Description>{m.workflow_editor_action_run_dirty_description()}</Dialog.Description>
			</Dialog.Header>
			<Dialog.Footer>
				<button type="button" class="workflow-button" onclick={() => (runChoice = false)}
					>{m.workflow_cancel()}</button
				>
				<button
					type="button"
					class="workflow-button"
					disabled={!session.canLaunch}
					onclick={startDraftLaunch}
					data-workflow-run-test-draft
				>
					{m.workflow_editor_action_test_draft()}
				</button>
				<button
					type="button"
					class="workflow-button workflow-button-primary"
					disabled={!session.canSave || session.publishing}
					onclick={openSaveAndRun}
					data-workflow-run-save-and-run
				>
					{m.workflow_editor_action_save_and_run()}
				</button>
			</Dialog.Footer>
		</Dialog.Content>
	</Dialog.Root>
{:else if visible && dialog === 'save'}
	<WorkflowSaveDialog
		{session}
		asCopy={saveAsCopy}
		onclose={() => {
			dialog = null;
			runAfterSave = false;
		}}
		onsaved={definitionSaved}
	/>
{:else if visible && dialog === 'launch' && draftLaunch}
	{@const surface = draftLaunch}
	{#key surface}
		<WorkflowLaunchDialog
			title={m.workflow_test_draft_title()}
			source={() => ({ draft: { bundle: session.bundle } })}
			inputs={launchInputs}
			lastSimulationDigest={session.simulation.result?.response.bundleDigest ?? null}
			receipt={session.startReceipt}
			onstarted={surface.onstarted}
			onclose={() => {
				dialog = null;
				cancelPreparation();
			}}
		/>
	{/key}
{:else if visible && savedLaunch}
	{@const launch = savedLaunch}
	{#key launch}
		<WorkflowSavedLaunch
			prepared={launch.prepared}
			earlier={launch.earlier}
			onstarted={launch.surface.onstarted}
			onclose={() => {
				savedLaunch = null;
				cancelPreparation();
			}}
		/>
	{/key}
{/if}
