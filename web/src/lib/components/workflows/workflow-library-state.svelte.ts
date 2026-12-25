import { untrack } from 'svelte';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import type { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import { createRandomId } from '$lib/utils/random-id.js';
import { deleteWorkflowDefinition } from '$lib/api/workflows.js';
import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
import {
	WORKFLOW_MAX_BUNDLE_BYTES,
	WORKFLOW_MAX_BUNDLE_FILES,
	type WorkflowDefinition,
	type WorkflowDeleteDefinitionRequest,
	type WorkflowRun,
} from '$shared/workflow-types';
import * as m from '$lib/paraglide/messages.js';
import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
import {
	WorkflowDefinitionBrowser,
	type WorkflowPreparedRevision,
} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import {
	WORKFLOW_SOURCE_FILE_MAX_BYTES,
	parseWorkflowSourceFile,
	type WorkflowSourceFileProblem,
} from '$lib/workflows/source/workflow-source-file.js';

import {
	workflowEditorSurface,
	type PresentationHostId,
} from '$lib/workspace/surface-types.js';
import { openLaunchedRun } from './open-launched-run.js';

interface LibraryOptions {
	readonly visible: boolean;
	readonly presentation: Exclude<PresentationHostId, 'dialog'>;
	readonly workflows: WorkflowWorkspace;
	readonly schedules: ScheduledPromptsStore;
	readonly notifications: Pick<NotificationsStore, 'error'>;
	readonly appShell: Pick<AppShellStore, 'openScheduledPrompts'>;
	readonly workspace: Pick<WorkspaceCoordinator, 'openWorkflowSurface'>;
}

interface DialogAttempt {
	readonly prepared: WorkflowPreparedRevision;
	readonly earlier: boolean;
	readonly epoch: number;
	readonly windowId: string | undefined;
	readonly generation: number;
}

export class WorkflowLibraryState {
	search = $state('');
	#launching = $state.raw<DialogAttempt | null>(null);
	#saving = $state.raw<{
		session: WorkflowDraftSession;
		action: 'import' | 'duplicate' | 'defaults';
		program?: WorkflowPreparedRevision['program'];
	} | null>(null);
	#deleting = $state.raw<{
		name: string;
		request: WorkflowDeleteDefinitionRequest;
		epoch: number;
	} | null>(null);
	#preparing = $state(false);
	#removingDraft = $state.raw<{ id: string; epoch: number } | null>(null);
	#draftError = $state<string | null>(null);
	#catalog = $state.raw(this.createCatalog());
	private catalogOwnerEpoch: number;
	private lastSaveEpoch: number;
	private selectedEpoch: number | null = null;
	private disposed = false;
	private transientGeneration = 0;

	private readonly searchText = $derived(this.search.trim().toLocaleLowerCase());

	readonly shownDrafts = $derived.by(() =>
		[
			...Object.values(this.options.workflows.drafts).map((draft) => ({
				id: draft.id,
				title: draft.displayName,
				edited: draft.dirty,
				open: true,
				canCopy: draft.canCheck,
			})),
			...this.options.workflows.storedDrafts
				.filter((draft) => !this.options.workflows.drafts[draft.id])
				.map((draft) => ({ ...draft, open: false, canCopy: true })),
		].filter((draft) => this.matches(draft.title || m.workflow_untitled(), this.searchText)),
	);
	readonly shownDefinitions = $derived(
		this.#catalog.definitions.filter((definition) => this.matches(definition.name, this.searchText)),
	);

	readonly schedulesByDefinition = $derived.by(() => {
		const result = new Map<string, { id: string; name?: string; next: string | null }[]>();
		for (const schedule of this.options.schedules.prompts) {
			if (schedule.target.type !== 'published-workflow') continue;
			const { definitionId, remainingFirings } = schedule.target;
			const current = result.get(definitionId) ?? [];
			current.push({
				id: schedule.id,
				name: schedule.name,
				next: schedule.enabled && remainingFirings > 0 ? schedule.schedule.nextRunAt : null,
			});
			result.set(definitionId, current);
		}
		return result;
	});

	private readonly windowId = $derived.by(() =>
		this.options.presentation === 'mobile' ? undefined : this.options.presentation,
	);
	readonly canInteract = $derived.by(() =>
		this.options.visible && this.options.workflows.ownerReady && !this.#preparing,
	);

	get launching() {
		return this.#launching;
	}

	get saving() {
		return this.#saving;
	}

	get deleting() {
		return this.#deleting;
	}

	get preparing() {
		return this.#preparing;
	}

	get removingDraft() {
		return this.#removingDraft;
	}

	get draftError() {
		return this.#draftError;
	}

	get catalog() {
		return this.#catalog;
	}

	get canImport() {
		return this.actionEpoch() !== null;
	}

	constructor(private readonly options: LibraryOptions) {
		this.catalogOwnerEpoch = this.options.workflows.ownerEpoch;
		this.lastSaveEpoch = this.options.workflows.saveEpoch;
	}

	dispose(): void {
		this.disposed = true;
		this.closeSave();
		this.#catalog.dispose();
	}

	watch(): void {
		$effect(() => {
			const epoch = this.options.workflows.ownerEpoch;
			const ready = this.options.workflows.ownerReady;
			if (epoch !== this.catalogOwnerEpoch) {
				this.catalogOwnerEpoch = epoch;
				untrack(() => this.clearTransient());
				untrack(() => this.replaceCatalog());
			}
			if (!this.options.visible || !ready) {
				untrack(() => this.clearTransient());
				return;
			}
			untrack(() => this.refresh());
			return untrack(() => this.options.schedules.watchDetails());
		});

		$effect(() => {
			const saveEpoch = this.options.workflows.saveEpoch;
			if (saveEpoch === this.lastSaveEpoch) return;
			this.lastSaveEpoch = saveEpoch;
			if (!this.options.visible || !this.options.workflows.ownerReady) return;
			untrack(() => void this.refreshCatalog());
		});

		$effect(() => {
			if (!this.options.visible || !this.options.workflows.ownerReady) return;
			void this.options.workflows.ownerEpoch;
			this.options.workflows.refreshStoredDrafts();
		});
	}

	cancelDelete(): void {
		this.#deleting = null;
	}

	cancelRemoveDraft(): void {
		this.#removingDraft = null;
	}

	requestDelete(definition: WorkflowDefinition): void {
		this.#deleting = {
			name: definition.name,
			epoch: this.options.workflows.ownerEpoch,
			request: {
				definitionId: definition.definitionId,
				expectedHead: definition.revision,
				requestId: createRandomId(),
			},
		};
	}

	requestRemoval(id: string): void {
		const epoch = this.actionEpoch();
		if (epoch !== null) this.#removingDraft = { id, epoch };
	}

	private createCatalog(): WorkflowDefinitionBrowser {
		return new WorkflowDefinitionBrowser(workflowDefinitionApi);
	}

	private replaceCatalog(): void {
		const previous = this.#catalog;
		this.#catalog = this.createCatalog();
		previous.dispose();
	}

	private clearTransient(): void {
		this.transientGeneration += 1;
		this.#catalog.clearSelection();
		this.selectedEpoch = null;
		this.#launching = null;
		this.closeSave();
		this.#deleting = null;
		this.#preparing = false;
		this.#removingDraft = null;
		this.#draftError = null;
	}

	private actionEpoch(): number | null {
		return !this.disposed && this.options.visible && this.options.workflows.ownerReady ? this.options.workflows.ownerEpoch : null;
	}

	private isCurrent(epoch: number): boolean {
		return !this.disposed && this.options.visible && this.options.workflows.ownerReady && this.options.workflows.ownerEpoch === epoch;
	}

	refresh(): void {
		if (!this.options.visible || !this.options.workflows.ownerReady || this.disposed) return;
		this.options.workflows.invalidateDefinitionCatalog();
		void this.options.schedules.refreshInBackground();
	}

	private async refreshCatalog(): Promise<void> {
		const epoch = this.options.workflows.ownerEpoch;
		const activeCatalog = this.#catalog;
		const selectedId = activeCatalog.selectedDefinitionId;
		const prime = this.options.workflows.saveHeads.captureCatalogPrime();
		const fresh = await activeCatalog.loadDefinitions();
		if (
			!this.isCurrent(epoch) ||
			activeCatalog !== this.#catalog ||
			activeCatalog.error ||
			activeCatalog.loadingDefinitions
		)
			return;
		prime(fresh);
		if (selectedId && activeCatalog.selectedDefinitionId === selectedId) {
			void activeCatalog.refreshHead();
		}
	}

	private async loadCatalogPage(more: boolean): Promise<void> {
		const epoch = this.actionEpoch();
		if (epoch === null) return;
		const activeCatalog = this.#catalog;
		const prime = this.options.workflows.saveHeads.captureCatalogPrime();
		const fresh = await activeCatalog.loadDefinitions(more);
		if (
			!this.isCurrent(epoch) ||
			activeCatalog !== this.#catalog ||
			activeCatalog.error ||
			activeCatalog.loadingDefinitions
		)
			return;
		prime(fresh);
	}

	retryCatalog(): void {
		void this.loadCatalogPage(false);
	}

	loadMoreCatalog(): void {
		void this.loadCatalogPage(true);
	}

	private matches(name: string, query: string): boolean {
		return name.toLocaleLowerCase().includes(query);
	}

	private reportFailure(error: unknown, epoch: number): void {
		if (!this.isCurrent(epoch)) return;
		this.options.notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	private openEditor(draftId: string, epoch: number): void {
		if (!this.isCurrent(epoch)) return;
		this.options.workflows.showEditor(draftId);
	}

	openDraft(draftId: string, epoch = this.actionEpoch()): void {
		if (epoch === null || !this.isCurrent(epoch)) return;
		if (!this.options.workflows.openDraft(draftId)) {
			this.#draftError = m.workflow_draft_unavailable();
			return;
		}
		this.#draftError = null;
		this.openEditor(draftId, epoch);
	}

	newWorkflow(): void {
		const epoch = this.actionEpoch();
		if (epoch === null) return;
		const session = this.options.workflows.createDraft();
		this.openEditor(session.id, epoch);
	}

	duplicateDraft(draftId: string): void {
		const epoch = this.actionEpoch();
		if (epoch === null) return;
		const copy = this.options.workflows.duplicateDraft(draftId);
		if (copy) this.openDraft(copy.id, epoch);
		else this.#draftError = m.workflow_draft_unavailable();
	}

	async removeDraft(): Promise<boolean> {
		const pending = this.#removingDraft;
		if (!pending || !this.isCurrent(pending.epoch)) return false;
		if (!this.options.workflows.removeClosedDraft(pending.id)) {
			this.options.notifications.error(m.workflow_draft_remove_failed());
			return false;
		}
		this.#draftError = null;
		return true;
	}

	openDefinition(definitionId: string): void {
		const epoch = this.actionEpoch();
		if (epoch === null) return;
		this.selectedEpoch = epoch;
		this.#draftError = null;
		void this.#catalog.selectDefinition(definitionId);
	}

	closeDetails(): void {
		this.#catalog.clearSelection();
		this.selectedEpoch = null;
	}

	openAsDraft(prepared: WorkflowPreparedRevision, asCopy: boolean): void {
		const epoch = this.selectedEpoch;
		if (epoch === null || !this.isCurrent(epoch)) return;
		this.closeDetails();
		const session = this.options.workflows.createDraftFromDefinition(prepared.revision, prepared.bundle, asCopy);
		this.openEditor(session.id, epoch);
	}

	restoreDefinition(prepared: WorkflowPreparedRevision, latest: WorkflowDefinition): void {
		const epoch = this.selectedEpoch;
		if (epoch === null || !this.isCurrent(epoch)) return;
		this.closeDetails();
		const session = this.options.workflows.createRestoreDraft(latest, prepared.bundle);
		this.openEditor(session.id, epoch);
	}

	prepareStart(prepared: WorkflowPreparedRevision, earlier: boolean): void {
		const epoch = this.selectedEpoch;
		if (epoch === null || !this.isCurrent(epoch)) return;
		this.closeDetails();
		this.#launching = { prepared, earlier, epoch, windowId: this.windowId, generation: this.transientGeneration };
	}

	private attemptCurrent(attempt: DialogAttempt): boolean {
		return (
			this.isCurrent(attempt.epoch) &&
			this.transientGeneration === attempt.generation &&
			this.windowId === attempt.windowId
		);
	}

	started(run: WorkflowRun, attempt: DialogAttempt): void {
		if (this.#launching !== attempt) return;
		this.#launching = null;
		if (!this.attemptCurrent(attempt)) return;
		void openLaunchedRun(this.options, run.runId, this.windowId);
	}

	closeLaunch(attempt: DialogAttempt): void {
		if (this.#launching === attempt) this.#launching = null;
	}

	viewSchedule(scheduleId?: string): void {
		if (this.actionEpoch() === null) return;
		this.options.workflows.closeLibrary();
		this.options.appShell.openScheduledPrompts(scheduleId);
	}

	private importProblem(problem: WorkflowSourceFileProblem): string {
		switch (problem.kind) {
			case 'too-large':
				return m.workflow_import_problem_too_large();
			case 'not-json':
				return m.workflow_import_problem_not_json();
			case 'not-bundle':
				return m.workflow_import_problem_not_bundle();
			case 'file-count':
				return m.workflow_import_problem_file_count({ max: WORKFLOW_MAX_BUNDLE_FILES });
			case 'invalid-path':
				return m.workflow_import_problem_invalid_path({ path: problem.path });
			case 'duplicate-path':
				return m.workflow_import_problem_duplicate_path({ path: problem.path });
			case 'not-text':
				return m.workflow_import_problem_not_text({ path: problem.path });
			case 'missing-entry':
				return m.workflow_import_problem_missing_entry();
			case 'over-limit':
				return m.workflow_import_problem_over_limit({ max: WORKFLOW_MAX_BUNDLE_BYTES });
		}
	}

	async importSource(file: File): Promise<void> {
		const epoch = this.actionEpoch();
		if (epoch === null) return;
		const generation = this.transientGeneration;
		const originWindow = this.windowId;
		const current = (): boolean =>
			this.isCurrent(epoch) && this.transientGeneration === generation && this.windowId === originWindow;
		if (!current()) return;
		if (file.size > WORKFLOW_SOURCE_FILE_MAX_BYTES) {
			this.options.notifications.error(
				m.workflow_import_failed({ detail: this.importProblem({ kind: 'too-large' }) }),
			);
			return;
		}
		let text: string;
		try {
			text = await file.text();
		} catch {
			if (current()) this.options.notifications.error(m.workflow_library_action_import_read_failed());
			return;
		}
		if (!current()) return;
		const parsed = parseWorkflowSourceFile(text);
		if (!parsed.ok) {
			if (!current()) return;
			this.options.notifications.error(m.workflow_import_failed({ detail: this.importProblem(parsed.problem) }));
			return;
		}
		const session = this.options.workflows.importDraft(parsed.bundle);
		session.setTitle(file.name.replace(/\.json$/i, ''));
		this.#saving = { session, action: 'import' };
	}

	closeSave(): void {
		const pending = this.#saving;
		this.#saving = null;
		if (
			!pending ||
			pending.session.publishing ||
			pending.session.publishReceipt.pending ||
			this.options.workflows.draft(pending.session.id) !== pending.session
		)
			return;
		const id = pending.session.id;
		this.options.workflows.disposeSurface(workflowEditorSurface(id));
		this.options.workflows.removeClosedDraft(id);
	}

	async deleteDefinition(): Promise<boolean> {
		const pending = this.#deleting;
		if (!pending || !this.isCurrent(pending.epoch)) return false;
		try {
			await deleteWorkflowDefinition(pending.request);
			if (this.isCurrent(pending.epoch)) this.options.workflows.invalidateDefinitionCatalog();
			return true;
		} catch (error) {
			this.reportFailure(error, pending.epoch);
			return false;
		}
	}

	async quickAction(
		definition: WorkflowDefinition,
		action: 'edit' | 'duplicate' | 'run' | 'defaults',
	): Promise<void> {
		const epoch = this.actionEpoch();
		if (epoch === null || this.#preparing) return;
		const current = this.#catalog;
		const generation = this.transientGeneration;
		const active = () =>
			this.isCurrent(epoch) && generation === this.transientGeneration && current === this.#catalog;
		this.selectedEpoch = epoch;
		this.#preparing = true;
		await current.selectDefinition(definition.definitionId, { prepareHead: false });
		if (!active()) return;
		const head = current.selectedDefinition;
		if (head && !current.error) await current.selectRevision(head);
		if (!active()) return;
		this.#preparing = false;
		const prepared = current.prepared;
		if (!current.ready || !prepared) return;
		if (action === 'edit') return this.openAsDraft(prepared, false);
		if (action === 'duplicate' || action === 'defaults') {
			this.closeDetails();
			const session = this.options.workflows.createDraftFromDefinition(
				prepared.revision,
				prepared.bundle,
				action === 'duplicate',
			);
			this.#saving = { session, action, program: prepared.program };
			return;
		}
		if (!prepared.program || prepared.diagnostics.some((d) => d.severity === 'error')) return;
		this.prepareStart(prepared, false);
	}
}
