import type { EditorState, StateEffect } from '@codemirror/state';
import type { FileDocumentRuntimePort } from '$lib/files/documents/file-document-state.svelte.js';
import type {
	CodeEditorDocument,
	CodeEditorViewState,
} from '$lib/files/editor/code-editor-controller.svelte.js';
import { createRandomId } from '$lib/utils/random-id.js';

const WORKFLOW_SOURCE_LANGUAGE = 'python';

export class WorkflowSourceBuffer implements CodeEditorDocument, CodeEditorViewState {
	readonly id = createRandomId();
	get language(): string | undefined {
		return this.relativePath.endsWith('.py') ? WORKFLOW_SOURCE_LANGUAGE : undefined;
	}
	lineSeparator = $state<'\n' | '\r' | '\r\n'>('\n');
	mixedLineEndings = $state(false);
	baseline = $state('');
	dirty = $state(false);
	bufferVersion = $state(0);
	editorRuntime: FileDocumentRuntimePort | null = null;
	editorState: EditorState | null = null;
	editorScrollSnapshot: StateEffect<unknown> | null = null;
	textScrollLeft = 0;
	textScrollTop = 0;
	requestedLine = $state<number | null>(null);
	requestedColumn = $state<number | null>(null);
	readonly refreshing = false;
	#content = $state.raw('');
	readonly #listeners = new Set<() => void>();

	constructor(
		readonly relativePath: string,
		content: string,
		readonly readOnly = false,
	) {
		this.#content = content;
		this.baseline = content;
	}

	get document(): CodeEditorDocument {
		return this;
	}

	get content(): string {
		void this.bufferVersion;
		return this.editorRuntime?.content() ?? this.#content;
	}

	replaceContent(content: string): void {
		if (this.editorRuntime) {
			this.editorRuntime.applyUserEdit(content);
			return;
		}
		if (this.#content === content) return;
		this.#content = content;
		this.bufferVersion += 1;
		this.dirty = content !== this.baseline;
		this.notifyChanged();
	}

	markBaseline(content = this.content): void {
		if (this.editorRuntime) this.editorRuntime.acceptBaseline(content);
		else {
			this.baseline = content;
			this.dirty = this.content !== content;
		}
	}

	attachRuntime(runtime: FileDocumentRuntimePort): void {
		this.editorRuntime = runtime;
		this.#content = '';
	}

	notifyChanged(): void {
		for (const listener of this.#listeners) listener();
	}

	onChange(listener: () => void): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	requestLocation(line: number, column?: number): void {
		this.requestedLine = line > 0 ? line : null;
		this.requestedColumn = column && column > 0 ? column : null;
	}

	dispose(): void {
		this.#listeners.clear();
		this.editorRuntime = null;
		this.editorState = null;
	}
}
