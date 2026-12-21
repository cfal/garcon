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
	detail(
		id: string,
		cursor: string | undefined,
		signal: AbortSignal,
	): Promise<WorkflowDefinitionResponse>;
	bundle(digest: string, signal: AbortSignal): Promise<WorkflowBundleResponse>;
	validate(
		request: WorkflowValidateRequest,
		signal: AbortSignal,
	): Promise<WorkflowValidateResponse>;
}

export interface WorkflowPreparedRevision {
	readonly revision: WorkflowDefinition;
	readonly bundle: WorkflowBundle;
	readonly program: WorkflowProgram | null;
	readonly diagnostics: readonly WorkflowDiagnostic[];
}

export async function loadPinnedWorkflowBundle(
	fetchBundle: WorkflowDefinitionApi['bundle'],
	digest: string,
	signal: AbortSignal,
): Promise<WorkflowBundle> {
	const response = await fetchBundle(digest, signal);
	if (response.bundleDigest !== digest)
		throw new Error(`Bundle ${response.bundleDigest} does not match ${digest}`);
	return response.bundle;
}

function message(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

function mergeByKey<T>(current: readonly T[], next: readonly T[], key: (item: T) => string): T[] {
	const seen = new Set(current.map(key));
	return [...current, ...next.filter((item) => !seen.has(key(item)))];
}

function revisionKey(revision: WorkflowDefinition): string {
	return `${revision.definitionId}:${revision.revision}:${revision.bundleDigest}`;
}

function mergeHeadPage(
	current: readonly WorkflowDefinition[],
	page: WorkflowDefinitionResponse,
): WorkflowDefinition[] {
	const incoming = mergeByKey([page.definition], page.revisions, revisionKey);
	const currentHead = current[0]?.revision ?? -1;
	return currentHead > page.definition.revision
		? mergeByKey(current, incoming, revisionKey)
		: mergeByKey(incoming, current, revisionKey);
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
	#detailDefinition = $state.raw<WorkflowDefinition | null>(null);
	#listController: AbortController | null = null;
	#detailController: AbortController | null = null;
	#headController: AbortController | null = null;
	#revisionController: AbortController | null = null;
	#disposed = false;

	constructor(private readonly api: WorkflowDefinitionApi) {}

	get selectedDefinition(): WorkflowDefinition | null {
		const definitionId = this.selectedDefinitionId;
		if (!definitionId) return null;
		const listed =
			this.definitions.find((definition) => definition.definitionId === definitionId) ?? null;
		const detailed = this.#detailDefinition;
		if (!detailed || detailed.definitionId !== definitionId) return listed;
		if (!listed || detailed.revision >= listed.revision) return detailed;
		return listed;
	}

	get ready(): boolean {
		const prepared = this.prepared;
		const selected = this.selectedRevision;
		return (
			prepared !== null &&
			selected !== null &&
			!this.preparing &&
			selected.definitionId === this.selectedDefinitionId &&
			prepared.revision.definitionId === selected.definitionId &&
			prepared.revision.revision === selected.revision &&
			prepared.revision.bundleDigest === selected.bundleDigest
		);
	}

	async loadDefinitions(more = false): Promise<readonly WorkflowDefinition[]> {
		if (this.#disposed) return [];
		const cursor = more ? (this.definitionsCursor ?? undefined) : undefined;
		if (more && (this.loadingDefinitions || !cursor)) return [];
		this.#listController?.abort();
		const controller = new AbortController();
		this.#listController = controller;
		this.loadingDefinitions = true;
		this.error = null;
		try {
			const page = await this.api.list(cursor, controller.signal);
			if (this.#listController !== controller || controller.signal.aborted) return [];
			this.definitions = more
				? mergeByKey(this.definitions, page.definitions, (definition) => definition.definitionId)
				: page.definitions;
			this.definitionsCursor = page.nextCursor ?? null;
			return page.definitions;
		} catch (error) {
			if (this.#listController !== controller || controller.signal.aborted || isAbortError(error))
				return [];
			this.error = message(error);
			return [];
		} finally {
			if (this.#listController === controller) {
				this.#listController = null;
				this.loadingDefinitions = false;
			}
		}
	}

	selectDefinition(
		definitionId: string,
		{ prepareHead = true }: { prepareHead?: boolean } = {},
	): Promise<void> {
		if (this.#disposed) return Promise.resolve();
		this.#detailController?.abort();
		this.#detailController = null;
		this.#headController?.abort();
		this.#headController = null;
		this.#cancelRevision();
		this.selectedDefinitionId = definitionId;
		this.#detailDefinition = null;
		this.revisions = [];
		this.revisionsCursor = null;
		this.selectedRevision = null;
		this.prepared = null;
		this.loadingRevisions = false;
		this.error = null;
		return this.#loadRevisions(definitionId, undefined, prepareHead);
	}

	loadMoreRevisions(): Promise<void> {
		const definitionId = this.selectedDefinitionId;
		const cursor = this.revisionsCursor;
		if (this.#disposed || !definitionId || !cursor || this.loadingRevisions)
			return Promise.resolve();
		return this.#loadRevisions(definitionId, cursor, false);
	}

	clearSelection(): void {
		if (this.#disposed) return;
		this.#detailController?.abort();
		this.#detailController = null;
		this.#headController?.abort();
		this.#headController = null;
		this.#cancelRevision();
		this.selectedDefinitionId = null;
		this.#detailDefinition = null;
		this.revisions = [];
		this.revisionsCursor = null;
		this.selectedRevision = null;
		this.prepared = null;
		this.loadingRevisions = false;
		this.error = null;
	}

	async refreshHead(): Promise<void> {
		const definitionId = this.selectedDefinitionId;
		if (this.#disposed || !definitionId) return;
		this.#headController?.abort();
		const controller = new AbortController();
		this.#headController = controller;
		this.error = null;
		try {
			const page = await this.api.detail(definitionId, undefined, controller.signal);
			if (this.#headController !== controller || controller.signal.aborted) return;
			if (this.selectedDefinitionId !== definitionId) return;
			if (page.definition.definitionId !== definitionId) {
				throw new Error(
					`Definition ${page.definition.definitionId} does not match ${definitionId}`,
				);
			}
			this.#applyHeadPage(page);
		} catch (error) {
			if (this.#headController !== controller || controller.signal.aborted || isAbortError(error))
				return;
			this.error = message(error);
		} finally {
			if (this.#headController === controller) this.#headController = null;
		}
	}

	async #loadRevisions(
		definitionId: string,
		cursor: string | undefined,
		prepareHead: boolean,
	): Promise<void> {
		const controller = new AbortController();
		this.#detailController = controller;
		this.loadingRevisions = true;
		try {
			const page = await this.api.detail(definitionId, cursor, controller.signal);
			if (this.#detailController !== controller || controller.signal.aborted) return;
			if (page.definition.definitionId !== definitionId) {
				throw new Error(
					`Definition ${page.definition.definitionId} does not match ${definitionId}`,
				);
			}
			if (cursor) {
				this.revisions = mergeByKey(this.revisions, page.revisions, revisionKey);
				this.revisionsCursor = page.nextCursor ?? null;
				return;
			}
			this.#applyHeadPage(page);
			this.revisionsCursor = page.nextCursor ?? null;
			if (prepareHead && this.selectedRevision === null) void this.selectRevision(page.definition);
		} catch (error) {
			if (this.#detailController !== controller || controller.signal.aborted || isAbortError(error))
				return;
			this.error = message(error);
		} finally {
			if (this.#detailController === controller) {
				this.#detailController = null;
				this.loadingRevisions = false;
			}
		}
	}

	async selectRevision(revision: WorkflowDefinition): Promise<void> {
		if (this.#disposed || revision.definitionId !== this.selectedDefinitionId) return;
		this.#cancelRevision();
		const controller = new AbortController();
		this.#revisionController = controller;
		this.selectedRevision = revision;
		this.prepared = null;
		this.error = null;
		this.preparing = true;
		try {
			const bundle = await loadPinnedWorkflowBundle(
				this.api.bundle,
				revision.bundleDigest,
				controller.signal,
			);
			if (this.#revisionController !== controller || controller.signal.aborted) return;
			const validation = await this.api.validate(
				{ draftRevision: revision.revision, bundle },
				controller.signal,
			);
			if (this.#revisionController !== controller || controller.signal.aborted) return;
			this.prepared = {
				revision,
				bundle,
				program: validation.program ?? null,
				diagnostics: validation.diagnostics,
			};
		} catch (error) {
			if (
				this.#revisionController !== controller ||
				controller.signal.aborted ||
				isAbortError(error)
			)
				return;
			this.error = message(error);
		} finally {
			if (this.#revisionController === controller) {
				this.#revisionController = null;
				this.preparing = false;
			}
		}
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#listController?.abort();
		this.#listController = null;
		this.loadingDefinitions = false;
		this.#detailController?.abort();
		this.#detailController = null;
		this.#headController?.abort();
		this.#headController = null;
		this.loadingRevisions = false;
		this.#cancelRevision();
	}

	#applyHeadPage(page: WorkflowDefinitionResponse): void {
		const detailed = this.#detailDefinition;
		if (
			!detailed ||
			detailed.definitionId !== page.definition.definitionId ||
			page.definition.revision >= detailed.revision
		) {
			this.#detailDefinition = page.definition;
		}
		this.#updateListedDefinition(page.definition);
		this.revisions = mergeHeadPage(this.revisions, page);
	}

	#updateListedDefinition(definition: WorkflowDefinition): void {
		const index = this.definitions.findIndex(
			(entry) => entry.definitionId === definition.definitionId,
		);
		if (index < 0) return;
		const current = this.definitions[index];
		if (current.revision > definition.revision) return;
		if (
			current.revision === definition.revision &&
			current.name === definition.name &&
			current.bundleDigest === definition.bundleDigest
		)
			return;
		this.definitions = this.definitions.with(index, definition);
	}

	#cancelRevision(): void {
		this.#revisionController?.abort();
		this.#revisionController = null;
		this.preparing = false;
	}
}
