import type { CanonicalFileIdentity, FileRevision } from '$shared/file-contracts';
import {
	isWorkflowEntryPath,
	isWorkflowRelativePath,
	type WorkflowCaptureFile,
	type WorkflowCaptureRequest,
	type WorkflowCaptureResponse,
	type WorkflowCapturedFile,
} from '$shared/workflow-capture';
import {
	isWorkflowSemanticsVersion,
	WORKFLOW_MAX_BUNDLE_FILES,
	type WorkflowBundle,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';

export interface WorkflowCaptureSnapshot {
	readonly bundleDigest: string;
	readonly bundle: WorkflowBundle;
	readonly files: readonly WorkflowCapturedFile[];
	readonly capturedAt: string;
}

export interface WorkflowManifestSnapshot {
	readonly executorId: string;
	readonly projectPath: string;
	readonly rootPath: string | null;
	readonly entry: string;
	readonly helpers: readonly string[];
	readonly captured: WorkflowCaptureSnapshot | null;
}

export interface WorkflowManifestDocument {
	readonly executorId: string;
	readonly canonicalFileRootPath: string;
	readonly relativePath: string;
	readonly dirty: boolean;
	readonly loading: boolean;
	readonly loadedRevision: FileRevision | null;
	currentContent(): string;
}

export interface WorkflowManifestDeps {
	capture(request: WorkflowCaptureRequest, signal: AbortSignal): Promise<WorkflowCaptureResponse>;
	resolveRoot(executorId: string, projectPath: string, relativePath: string): Promise<string>;
	documents(): readonly WorkflowManifestDocument[];
	onCaptured(): void;
	onChange(): void;
}

export type WorkflowManifestPathProblem = 'invalid' | 'duplicate' | 'limit';

export type WorkflowCaptureFailure =
	| { readonly kind: 'request'; readonly message: string; readonly code: string | null }
	| {
			readonly kind: 'buffer';
			readonly reason: 'loading' | 'ambiguous' | 'no-baseline';
			readonly path: string;
	  };

class WorkflowCaptureBufferProblem extends Error {
	constructor(
		readonly reason: 'loading' | 'ambiguous' | 'no-baseline',
		readonly path: string,
	) {
		super(`${reason}: ${path}`);
	}
}

export function workflowPathKey(path: string): string {
	return path.toLowerCase();
}

export function joinedFilePath(root: string, relativePath: string): string {
	const separator = root.endsWith('/') || root.endsWith('\\') ? '' : '/';
	return `${root}${separator}${relativePath}`;
}

export function hasCaseFoldedDuplicate(paths: readonly string[]): boolean {
	return new Set(paths.map(workflowPathKey)).size !== paths.length;
}

export function parseManifestSnapshot(value: unknown): WorkflowManifestSnapshot | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	if (
		typeof source.executorId !== 'string' ||
		typeof source.projectPath !== 'string' ||
		typeof source.entry !== 'string' ||
		!isWorkflowEntryPath(source.entry)
	) {
		return null;
	}
	const helpers = Array.isArray(source.helpers)
		? source.helpers.filter(
				(path): path is string =>
					typeof path === 'string' && isWorkflowRelativePath(path) && path !== source.entry,
			)
		: [];
	const seen = new Set([workflowPathKey(source.entry)]);
	const unique = helpers.filter((path) => {
		const key = workflowPathKey(path);
		if (seen.has(key)) return false;
		seen.add(key);
		return true;
	});
	return {
		executorId: source.executorId,
		projectPath: source.projectPath,
		rootPath: typeof source.rootPath === 'string' ? source.rootPath : null,
		entry: source.entry,
		helpers: unique.slice(0, WORKFLOW_MAX_BUNDLE_FILES - 1),
		captured: parseCaptured(source.captured),
	};
}

function parseCaptured(value: unknown): WorkflowCaptureSnapshot | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	const bundle = source.bundle as Record<string, unknown> | undefined;
	if (
		typeof source.bundleDigest !== 'string' ||
		typeof source.capturedAt !== 'string' ||
		!bundle ||
		typeof bundle.entry !== 'string' || !isWorkflowEntryPath(bundle.entry) ||
		typeof bundle.files !== 'object' ||
		bundle.files === null ||
		!Object.values(bundle.files).every((content) => typeof content === 'string') ||
		!Array.isArray(source.files)
	) {
		return null;
	}
	const { semanticsVersion } = bundle;
	if (!isWorkflowSemanticsVersion(semanticsVersion)) return null;
	return {
		bundleDigest: source.bundleDigest,
		bundle: {
			entry: bundle.entry,
			files: { ...(bundle.files as Record<string, string>) },
			semanticsVersion,
		},
		files: (source.files as WorkflowCapturedFile[]).filter(
			(file) => typeof file?.path === 'string' && typeof file.revision === 'string',
		),
		capturedAt: source.capturedAt,
	};
}

export class WorkflowManifestState {
	readonly executorId: string;
	readonly projectPath: string;
	rootPath = $state<string | null>(null);
	#entry = $state('');
	#helpers = $state.raw<readonly string[]>([]);
	captured = $state.raw<WorkflowCaptureSnapshot | null>(null);
	capturing = $state(false);
	failure = $state.raw<WorkflowCaptureFailure | null>(null);
	revision = $state(0);
	#captureEpoch = $state(0);
	#controller: AbortController | null = null;
	#disposed = false;

	constructor(
		snapshot: WorkflowManifestSnapshot,
		private readonly deps: WorkflowManifestDeps,
	) {
		this.executorId = snapshot.executorId;
		this.projectPath = snapshot.projectPath;
		this.rootPath = snapshot.rootPath;
		this.#entry = snapshot.entry;
		this.#helpers = snapshot.helpers;
		this.captured = snapshot.captured;
	}

	get entry(): string {
		return this.#entry;
	}

	set entry(value: string) {
		if (value === this.#entry) return;
		this.#entry = value;
		this.#captureEpoch += 1;
	}

	get helpers(): readonly string[] {
		return this.#helpers;
	}

	set helpers(value: readonly string[]) {
		if (value === this.#helpers) return;
		this.#helpers = value;
		this.#captureEpoch += 1;
	}

	get captureEpoch(): number {
		return this.#captureEpoch;
	}

	get paths(): readonly string[] {
		return [this.#entry, ...this.#helpers];
	}

	get bundle(): WorkflowBundle | null {
		return this.captured?.bundle ?? null;
	}

	get manifestChanged(): boolean {
		const captured = this.captured;
		if (!captured) return false;
		const capturedPaths = Object.keys(captured.bundle.files).sort();
		const paths = [...this.paths].sort();
		return (
			captured.bundle.entry !== this.entry ||
			capturedPaths.length !== paths.length ||
			capturedPaths.some((path, index) => path !== paths[index])
		);
	}

	get changedSinceCapture(): readonly string[] {
		const captured = this.captured;
		if (!captured) return [];
		const changed: string[] = [];
		for (const [path, documents] of this.#openDocuments()) {
			const content = captured.bundle.files[path];
			if (content === undefined) continue;
			if (documents.some((document) => !document.loading && document.currentContent() !== content)) {
				changed.push(path);
			}
		}
		return changed;
	}

	get stale(): boolean {
		return this.manifestChanged || this.changedSinceCapture.length > 0 || this.#hasLoadingDocument();
	}

	unsavedPaths(): ReadonlySet<string> {
		const unsaved = new Set<string>();
		for (const [path, documents] of this.#openDocuments()) {
			if (documents.some((document) => document.dirty)) unsaved.add(path);
		}
		return unsaved;
	}

	addHelper(path: string): WorkflowManifestPathProblem | null {
		const normalized = path.trim();
		if (!isWorkflowRelativePath(normalized)) return 'invalid';
		const key = workflowPathKey(normalized);
		if (this.paths.some((existing) => workflowPathKey(existing) === key)) return 'duplicate';
		if (this.paths.length >= WORKFLOW_MAX_BUNDLE_FILES) return 'limit';
		this.helpers = [...this.helpers, normalized];
		this.deps.onChange();
		return null;
	}

	removeHelper(path: string): void {
		if (!this.helpers.includes(path)) return;
		this.helpers = this.helpers.filter((entry) => entry !== path);
		this.deps.onChange();
	}

	async capture(): Promise<boolean> {
		if (this.#disposed) return false;
		this.#captureEpoch += 1;
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		this.capturing = true;
		this.failure = null;
		try {
			const rootPath =
				this.rootPath ??
				(await this.deps.resolveRoot(this.executorId, this.projectPath, this.entry));
			if (controller.signal.aborted) return false;
			this.rootPath = rootPath;
			const request: WorkflowCaptureRequest = {
				executorId: this.executorId,
				projectPath: this.projectPath,
				entry: this.entry,
				files: this.paths.map((path) => this.#captureFile(path)),
			};
			const response = await this.deps.capture(request, controller.signal);
			if (controller.signal.aborted || this.#disposed) return false;
			this.rootPath = response.rootPath;
			this.captured = {
				bundleDigest: response.bundleDigest,
				bundle: response.bundle,
				files: response.files,
				capturedAt: new Date().toISOString(),
			};
			this.revision += 1;
			this.deps.onChange();
			this.deps.onCaptured();
			return true;
		} catch (error) {
			if (controller.signal.aborted || this.#disposed || isAbortError(error)) return false;
			this.failure =
				error instanceof WorkflowCaptureBufferProblem
					? { kind: 'buffer', reason: error.reason, path: error.path }
					: {
							kind: 'request',
							message: error instanceof Error ? error.message : String(error),
							code: error instanceof ApiError ? (error.errorCode ?? null) : null,
						};
			return false;
		} finally {
			if (this.#controller === controller) {
				this.#controller = null;
				this.capturing = false;
			}
		}
	}

	snapshot(): WorkflowManifestSnapshot {
		return {
			executorId: this.executorId,
			projectPath: this.projectPath,
			rootPath: this.rootPath,
			entry: this.entry,
			helpers: this.helpers,
			captured: this.captured,
		};
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#captureEpoch += 1;
		this.capturing = false;
		this.#controller?.abort();
		this.#controller = null;
	}

	documentFor(path: string): WorkflowManifestDocument | null {
		return this.#openDocuments().get(path)?.[0] ?? null;
	}

	#captureFile(path: string): WorkflowCaptureFile {
		const documents = this.#openDocuments().get(path) ?? [];
		if (documents.length === 0) return { path };
		if (documents.some((document) => document.loading)) {
			throw new WorkflowCaptureBufferProblem('loading', path);
		}
		const dirty = documents.filter((document) => document.dirty);
		if (
			documents.length > 1 &&
			(dirty.length > 0 ||
				documents.some((document) => document.currentContent() !== documents[0].currentContent()))
		) {
			throw new WorkflowCaptureBufferProblem('ambiguous', path);
		}
		const document = documents[0];
		if (!document.loadedRevision) {
			if (document.dirty) throw new WorkflowCaptureBufferProblem('no-baseline', path);
			return { path };
		}
		if (!document.dirty) return { path, expectedRevision: document.loadedRevision };
		const identity: CanonicalFileIdentity = {
			executorId: document.executorId,
			canonicalFileRootPath: document.canonicalFileRootPath,
			normalizedRelativePath: document.relativePath,
		};
		return {
			path,
			expectedRevision: document.loadedRevision,
			buffer: { identity, content: document.currentContent() },
		};
	}

	#hasLoadingDocument(): boolean {
		if (!this.captured) return false;
		for (const documents of this.#openDocuments().values()) {
			if (documents.some((document) => document.loading)) return true;
		}
		return false;
	}

	#openDocuments(): Map<string, WorkflowManifestDocument[]> {
		const rootPath = this.rootPath;
		const documents = new Map<string, WorkflowManifestDocument[]>();
		if (!rootPath) return documents;
		const byJoinedPath = new Map(this.paths.map((path) => [joinedFilePath(rootPath, path), path]));
		for (const document of this.deps.documents()) {
			if (document.executorId !== this.executorId) continue;
			const path = byJoinedPath.get(
				joinedFilePath(document.canonicalFileRootPath, document.relativePath),
			);
			if (!path) continue;
			documents.set(path, [...(documents.get(path) ?? []), document]);
		}
		return documents;
	}
}
