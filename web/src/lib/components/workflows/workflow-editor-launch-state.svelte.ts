import type { WorkflowDefinition, WorkflowRun } from '$shared/workflow-types';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
import {
	WorkflowDefinitionBrowser,
	type WorkflowDefinitionApi,
	type WorkflowPreparedRevision,
} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
import type { WorkflowPublishedLink } from '$lib/workflows/drafts/workflow-draft-storage.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { workflowRunSurface, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import * as m from '$lib/paraglide/messages.js';

const MAX_DEFINITION_REVISION_PAGES = 1000;

export interface WorkflowEditorLaunchSource {
	readonly workflows: WorkflowWorkspace;
	readonly workspace: Pick<WorkspaceCoordinator, 'openWorkflowSurface'>;
	readonly notifications: Pick<NotificationsStore, 'error'>;
	readonly api?: WorkflowDefinitionApi;
	session(): WorkflowDraftSession;
	presentation(): WorkspaceWindowId | 'mobile';
	visible(): boolean;
}

interface WorkflowLaunchOrigin {
	readonly token: number;
	readonly epoch: number;
	readonly session: WorkflowDraftSession;
	readonly presentation: WorkspaceWindowId | 'mobile';
}

interface WorkflowLaunchSurface {
	readonly origin: WorkflowLaunchOrigin;
	readonly onstarted: (run: WorkflowRun) => void;
}

export interface WorkflowStaleHead {
	readonly linked: WorkflowDefinition;
	readonly latest: WorkflowDefinition;
	readonly prepared: WorkflowPreparedRevision;
}

export interface WorkflowPreparedLaunch {
	readonly prepared: WorkflowPreparedRevision;
	readonly earlier: boolean;
	readonly onstarted: (run: WorkflowRun) => void;
}

interface WorkflowEditorSnapshot {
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
}

function sameDefinition(link: WorkflowPublishedLink, definition: WorkflowPublishedLink): boolean {
	return (
		link.definitionId === definition.definitionId &&
		link.revision === definition.revision &&
		link.bundleDigest === definition.bundleDigest
	);
}

function manifestSnapshot(
	manifest: NonNullable<WorkflowDraftSession['manifest']>,
): WorkflowEditorSnapshot['manifest'] {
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

function editorSnapshot(target: WorkflowDraftSession): WorkflowEditorSnapshot {
	const manifest = target.manifest;
	return {
		title: target.title,
		bufferVersion: target.source.bufferVersion,
		manifest: manifest ? manifestSnapshot(manifest) : null,
	};
}

function sameManifestSnapshot(
	left: WorkflowEditorSnapshot['manifest'],
	right: WorkflowEditorSnapshot['manifest'],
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

function editorIntentCurrent(
	target: WorkflowDraftSession,
	captured: WorkflowEditorSnapshot,
): boolean {
	if (!editorReady(target)) return false;
	const current = editorSnapshot(target);
	return (
		current.title === captured.title &&
		current.bufferVersion === captured.bufferVersion &&
		sameManifestSnapshot(current.manifest, captured.manifest)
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

export class WorkflowEditorLaunchState {
	saveDialogOpen = $state(false);
	saveAsCopy = $state(false);
	preparing = $state(false);
	prepareError = $state<string | null>(null);
	prepareUnavailable = $state(false);
	prepareInvalid = $state(false);
	prepareChanged = $state(false);
	notice = $state<'not-launched' | null>(null);
	staleHead = $state.raw<WorkflowStaleHead | null>(null);
	savedLaunch = $state.raw<WorkflowPreparedLaunch | null>(null);
	readonly canRun = $derived.by(() => {
		const session = this.source.session();
		return (
			!session.publishing &&
			session.publishReceipt.pending === null &&
			(session.published !== null || session.canSave || session.canLaunch)
		);
	});
	#runAfterSave = false;
	#browser: WorkflowDefinitionBrowser | null = null;
	#prepareToken = 0;
	#launchToken = 0;
	#disposed = false;
	#ownerEpoch: number | null = null;
	#session: WorkflowDraftSession | null = null;

	constructor(readonly source: WorkflowEditorLaunchSource) {}

	syncOwner(): void {
		const epoch = this.source.workflows.ownerEpoch;
		if (epoch === this.#ownerEpoch) return;
		this.#ownerEpoch = epoch;
		this.reset();
	}

	syncSession(): void {
		const session = this.source.session();
		if (session === this.#session) return;
		this.#session = session;
		this.reset();
	}

	reset(): void {
		this.closeSaveDialog();
		this.notice = null;
		this.clearLaunchAttempt();
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.cancelPreparation();
	}

	cancelPreparation(): void {
		this.#prepareToken += 1;
		this.#launchToken += 1;
		this.#browser?.dispose();
		this.#browser = null;
		this.preparing = false;
	}

	clearLaunchAttempt(): void {
		this.cancelPreparation();
		this.savedLaunch = null;
		this.staleHead = null;
		this.prepareError = null;
		this.prepareUnavailable = false;
		this.prepareInvalid = false;
		this.prepareChanged = false;
		this.notice = null;
	}

	save(): void {
		this.#openSaveDialog(false, false);
	}

	saveAsCopyDialog(): void {
		this.#openSaveDialog(true, false);
	}

	run(): void {
		if (this.preparing) return;
		const session = this.source.session();
		if (session.hasUnsavedChanges) {
			this.#openSaveDialog(false, true);
			return;
		}
		const published = session.published;
		if (!published || !this.canRun) return;
		this.clearLaunchAttempt();
		void this.prepareSavedLaunch(published, false);
	}

	closeSaveDialog(): void {
		this.saveDialogOpen = false;
		this.saveAsCopy = false;
		this.#runAfterSave = false;
	}

	closeSavedLaunch(): void {
		this.savedLaunch = null;
		this.cancelPreparation();
	}

	definitionSaved(definition: WorkflowDefinition, current: boolean): void {
		const shouldRun = this.#runAfterSave;
		this.closeSaveDialog();
		if (!shouldRun) return;
		if (!current) {
			this.notice = 'not-launched';
			return;
		}
		void this.prepareSavedLaunch(definition, false);
	}

	runEarlierSave(): void {
		const linked = this.staleHead?.linked ?? null;
		if (!linked) return;
		this.staleHead = null;
		void this.prepareSavedLaunch(linked, true);
	}

	dismissStaleHead(): void {
		this.staleHead = null;
	}

	async reloadLatest(): Promise<void> {
		const stale = this.staleHead;
		const { workflows } = this.source;
		if (!stale || !workflows.ownerReady || !this.source.visible()) return;
		const target = this.source.session();
		const epoch = workflows.ownerEpoch;
		if (!this.#stillCurrent(epoch, target, this.source.presentation())) return;
		const prepared = stale.prepared;
		if (
			prepared.revision.definitionId !== stale.latest.definitionId ||
			prepared.revision.revision !== stale.latest.revision ||
			prepared.revision.bundleDigest !== stale.latest.bundleDigest
		) {
			return;
		}
		const next = workflows.createDraftFromDefinition(stale.latest, prepared.bundle);
		this.clearLaunchAttempt();
		workflows.showEditor(next.id);
	}

	#createLaunchSurface(): WorkflowLaunchSurface {
		this.#launchToken += 1;
		const origin: WorkflowLaunchOrigin = {
			token: this.#launchToken,
			epoch: this.source.workflows.ownerEpoch,
			session: this.source.session(),
			presentation: this.source.presentation(),
		};
		return { origin, onstarted: (run) => this.#startedRun(run, origin) };
	}

	#openSaveDialog(asCopy: boolean, run: boolean): void {
		const session = this.source.session();
		if (!session.canSave || session.publishing) return;
		if (!asCopy && !session.hasUnsavedChanges) return;
		this.clearLaunchAttempt();
		this.saveAsCopy = asCopy;
		this.#runAfterSave = run;
		this.saveDialogOpen = true;
	}

	#editorOriginCurrent(origin: WorkflowLaunchOrigin): boolean {
		const { workflows } = this.source;
		return (
			!this.#disposed &&
			this.source.visible() &&
			this.source.session() === origin.session &&
			this.source.presentation() === origin.presentation &&
			workflows.ownerReady &&
			workflows.ownerEpoch === origin.epoch &&
			workflows.draft(origin.session.id) === origin.session
		);
	}

	#launchOriginCurrent(origin: WorkflowLaunchOrigin): boolean {
		return origin.token === this.#launchToken && this.#editorOriginCurrent(origin);
	}

	#stillCurrent(
		epoch: number,
		target: WorkflowDraftSession,
		windowId: WorkspaceWindowId | 'mobile',
	): boolean {
		const { workflows } = this.source;
		return (
			!this.#disposed &&
			this.source.session() === target &&
			this.source.presentation() === windowId &&
			this.source.visible() &&
			workflows.ownerReady &&
			workflows.ownerEpoch === epoch &&
			workflows.draft(target.id) === target
		);
	}

	#launchAuthorityCurrent(
		epoch: number,
		target: WorkflowDraftSession,
		windowId: WorkspaceWindowId | 'mobile',
	): boolean {
		return (
			this.#stillCurrent(epoch, target, windowId) &&
			!target.publishing &&
			target.publishReceipt.pending === null &&
			target.published !== null
		);
	}

	async prepareSavedLaunch(
		definition: WorkflowPublishedLink,
		earlierRequested: boolean,
	): Promise<void> {
		const target = this.source.session();
		const windowId = this.source.presentation();
		const { workflows } = this.source;
		if (
			!workflows.ownerReady ||
			!this.source.visible() ||
			target.publishing ||
			target.publishReceipt.pending !== null
		) {
			return;
		}
		const epoch = workflows.ownerEpoch;
		const linked = target.published;
		if (
			!linked ||
			!sameDefinition(linked, definition) ||
			!this.#stillCurrent(epoch, target, windowId)
		) {
			return;
		}
		this.cancelPreparation();
		const token = this.#prepareToken;
		this.prepareError = null;
		this.prepareUnavailable = false;
		this.prepareInvalid = false;
		this.prepareChanged = false;
		this.staleHead = null;
		this.savedLaunch = null;
		this.notice = null;
		if (!editorReady(target)) {
			this.prepareChanged = true;
			return;
		}
		const snapshot = editorSnapshot(target);
		const currentBrowser = new WorkflowDefinitionBrowser(this.source.api ?? workflowDefinitionApi);
		this.#browser = currentBrowser;
		this.preparing = true;
		const stillPrepared = () =>
			token === this.#prepareToken && this.#stillCurrent(epoch, target, windowId);
		try {
			await currentBrowser.selectDefinition(definition.definitionId, { prepareHead: false });
			if (!stillPrepared()) return;
			const latest = currentBrowser.selectedDefinition;
			if (!latest || latest.definitionId !== definition.definitionId) {
				if (currentBrowser.error) throw new Error(currentBrowser.error);
				this.prepareUnavailable = true;
				return;
			}
			const pinned = await locatePinnedRevision(currentBrowser, definition, latest, stillPrepared);
			if (!stillPrepared()) return;
			if (!pinned) {
				if (currentBrowser.error) throw new Error(currentBrowser.error);
				this.prepareUnavailable = true;
				return;
			}
			const targetRevision = earlierRequested ? pinned : latest;
			await currentBrowser.selectRevision(targetRevision);
			if (!stillPrepared() || !this.#launchAuthorityCurrent(epoch, target, windowId)) return;
			const currentLinked = target.published;
			if (!currentLinked || !sameDefinition(currentLinked, pinned)) return;
			if (!editorIntentCurrent(target, snapshot)) {
				this.prepareChanged = true;
				return;
			}
			if (!earlierRequested && (target.hasUnsavedChanges || !target.canLaunch)) {
				this.prepareChanged = true;
				return;
			}
			const prepared = verifiedPreparation(currentBrowser, targetRevision);
			if (!prepared) {
				if (currentBrowser.error) throw new Error(currentBrowser.error);
				this.prepareInvalid = true;
				return;
			}
			const headChanged =
				latest.revision !== pinned.revision || latest.bundleDigest !== pinned.bundleDigest;
			if (!earlierRequested && headChanged) {
				this.staleHead = { linked: pinned, latest, prepared };
				return;
			}
			const surface = this.#createLaunchSurface();
			this.savedLaunch = {
				prepared,
				earlier: earlierRequested && headChanged,
				onstarted: surface.onstarted,
			};
		} catch (error) {
			if (stillPrepared()) {
				this.prepareError = error instanceof Error ? error.message : String(error);
			}
		} finally {
			if (token === this.#prepareToken) this.preparing = false;
		}
	}

	#startedRun(run: WorkflowRun, origin: WorkflowLaunchOrigin): void {
		if (!this.#launchOriginCurrent(origin)) return;
		this.#launchToken += 1;
		const attemptToken = this.#launchToken;
		const { workflows, workspace, notifications } = this.source;
		this.savedLaunch = null;
		this.notice = null;
		workflows.closeLibrary();
		workflows.openRun(run.runId);
		void workflows.showLatestRuns();
		const windowId = origin.presentation === 'mobile' ? undefined : origin.presentation;
		void workspace.openWorkflowSurface(workflowRunSurface(run.runId), windowId).catch((error) => {
			if (!this.#editorOriginCurrent(origin) || this.#launchToken !== attemptToken) return;
			notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
		});
	}
}
