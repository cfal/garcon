import type {
	WorkflowBundle,
	WorkflowBundleResponse,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowDefinitionsResponse,
	WorkflowDiagnostic,
	WorkflowProgram,
	WorkflowValidateRequest,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';

export interface WorkflowDefinitionApi {
	list(cursor: string | undefined, signal: AbortSignal): Promise<WorkflowDefinitionsResponse>;
	detail(id: string, cursor: string | undefined, signal: AbortSignal): Promise<WorkflowDefinitionResponse>;
	bundle(digest: string, signal: AbortSignal): Promise<WorkflowBundleResponse>;
	validate(request: WorkflowValidateRequest, signal: AbortSignal): Promise<WorkflowValidateResponse>;
}

export interface WorkflowPreparedRevision {
	readonly revision: WorkflowDefinition;
	readonly bundle: WorkflowBundle;
	readonly program: WorkflowProgram | null;
	readonly diagnostics: readonly WorkflowDiagnostic[];
}

export async function loadPinnedWorkflowBundle(
	fetchBundle: WorkflowDefinitionApi['bundle'], digest: string, signal: AbortSignal,
): Promise<WorkflowBundle> {
	const response = await fetchBundle(digest, signal);
	if (response.bundleDigest !== digest) throw new Error(`Bundle ${response.bundleDigest} does not match ${digest}`);
	return response.bundle;
}

function message(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

function mergeByKey<T>(current: readonly T[], next: readonly T[], key: (item: T) => string): T[] {
	const seen = new Set(current.map(key));
	return [...current, ...next.filter((item) => !seen.has(key(item)))];
}

export class WorkflowDefinitionBrowser {
	definitions = $state.raw<readonly WorkflowDefinition[]>([]);
	definitionsCursor = $state<string | null>(null);
	loadingDefinitions = $state(false);
	selectedDefinitionId = $state<string | null>(null);
	revisions = $state.raw<readonly WorkflowDefinition[]>([]);
	revisionsCursor = $state<string | null>(null);
	loadingRevisions = $state(false);
	selectedRevision = $state.raw<WorkflowDefinition | null>(null);
	prepared = $state.raw<WorkflowPreparedRevision | null>(null);
	preparing = $state(false);
	error = $state<string | null>(null);
	#listController: AbortController | null = null;
	#selectionController: AbortController | null = null;
	#revisionController: AbortController | null = null;
	#selectionGeneration = 0;
	#revisionGeneration = 0;
	#disposed = false;

	constructor(private readonly api: WorkflowDefinitionApi) {}

	get selectedDefinition(): WorkflowDefinition | null {
		return this.definitions.find((definition) => definition.definitionId === this.selectedDefinitionId) ?? null;
	}

	get ready(): boolean {
		const prepared = this.prepared;
		const selected = this.selectedRevision;
		return (
			prepared !== null &&
			selected !== null &&
			!this.preparing &&
			prepared.revision.definitionId === selected.definitionId &&
			prepared.revision.revision === selected.revision
		);
	}

	async loadDefinitions(more = false): Promise<void> {
		if (this.#disposed || this.loadingDefinitions) return;
		const cursor = more ? (this.definitionsCursor ?? undefined) : undefined;
		if (more && !cursor) return;
		const controller = new AbortController();
		this.#listController = controller;
		this.loadingDefinitions = true;
		this.error = null;
		try {
			const page = await this.api.list(cursor, controller.signal);
			if (controller.signal.aborted) return;
			this.definitions = more
				? mergeByKey(this.definitions, page.definitions, (definition) => definition.definitionId)
				: page.definitions;
			this.definitionsCursor = page.nextCursor ?? null;
		} catch (error) {
			if (!controller.signal.aborted && !isAbortError(error)) this.error = message(error);
		} finally {
			if (this.#listController === controller) {
				this.#listController = null;
				this.loadingDefinitions = false;
			}
		}
	}

	async selectDefinition(definitionId: string): Promise<void> {
		if (this.#disposed) return;
		const generation = ++this.#selectionGeneration;
		this.#selectionController?.abort();
		this.#cancelRevision();
		const controller = new AbortController();
		this.#selectionController = controller;
		this.selectedDefinitionId = definitionId;
		this.revisions = [];
		this.revisionsCursor = null;
		this.selectedRevision = null;
		this.prepared = null;
		this.error = null;
		this.loadingRevisions = true;
		try {
			const page = await this.api.detail(definitionId, undefined, controller.signal);
			if (generation !== this.#selectionGeneration) return;
			this.revisions = page.revisions.length > 0 ? page.revisions : [page.definition];
			this.revisionsCursor = page.nextCursor ?? null;
		} catch (error) {
			if (generation === this.#selectionGeneration && !isAbortError(error)) this.error = message(error);
		} finally {
			if (generation === this.#selectionGeneration) {
				this.#selectionController = null;
				this.loadingRevisions = false;
			}
		}
	}

	async loadMoreRevisions(): Promise<void> {
		const definitionId = this.selectedDefinitionId;
		const cursor = this.revisionsCursor;
		if (!definitionId || !cursor || this.loadingRevisions || this.#disposed) return;
		const generation = this.#selectionGeneration;
		const controller = new AbortController();
		this.#selectionController = controller;
		this.loadingRevisions = true;
		try {
			const page = await this.api.detail(definitionId, cursor, controller.signal);
			if (generation !== this.#selectionGeneration) return;
			this.revisions = mergeByKey(this.revisions, page.revisions, (revision) => String(revision.revision));
			this.revisionsCursor = page.nextCursor ?? null;
		} catch (error) {
			if (generation === this.#selectionGeneration && !isAbortError(error)) this.error = message(error);
		} finally {
			if (generation === this.#selectionGeneration) {
				this.#selectionController = null;
				this.loadingRevisions = false;
			}
		}
	}

	async selectRevision(revision: WorkflowDefinition): Promise<void> {
		if (this.#disposed || revision.definitionId !== this.selectedDefinitionId) return;
		this.#cancelRevision();
		const selection = this.#selectionGeneration;
		const generation = ++this.#revisionGeneration;
		const controller = new AbortController();
		this.#revisionController = controller;
		this.selectedRevision = revision;
		this.prepared = null;
		this.error = null;
		this.preparing = true;
		const current = () =>
			!this.#disposed && selection === this.#selectionGeneration && generation === this.#revisionGeneration;
		try {
			const bundle = await loadPinnedWorkflowBundle(this.api.bundle, revision.bundleDigest, controller.signal);
			if (!current()) return;
			const validation = await this.api.validate(
				{ draftRevision: revision.revision, bundle },
				controller.signal,
			);
			if (!current()) return;
			this.prepared = {
				revision,
				bundle,
				program: validation.program ?? null,
				diagnostics: validation.diagnostics,
			};
		} catch (error) {
			if (current() && !isAbortError(error)) this.error = message(error);
		} finally {
			if (generation === this.#revisionGeneration) {
				this.#revisionController = null;
				this.preparing = false;
			}
		}
	}

	dispose(): void {
		this.#disposed = true;
		this.#listController?.abort();
		this.#selectionController?.abort();
		this.#cancelRevision();
		this.#selectionGeneration += 1;
	}

	#cancelRevision(): void {
		this.#revisionGeneration += 1;
		this.#revisionController?.abort();
		this.#revisionController = null;
		this.preparing = false;
	}
}
