import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type {
	CodeEditorController,
	EditorPresentationSettings,
} from '$lib/files/editor/code-editor-controller.svelte.js';
import type {
	TextEditorOptions,
	WorkflowEditorMarker,
	WorkflowEditorRuntimeModule,
} from './workflow-editor-runtime.js';
import type { WorkflowSourceBuffer } from './workflow-source-buffer.svelte.js';

export type SourceEditorSettings = Pick<
	LocalSettingsStore,
	| 'codeEditorVimMode'
	| 'codeEditorWordWrap'
	| 'codeEditorLineNumbers'
	| 'codeEditorFontSize'
	| 'textEditorWordWrap'
	| 'textEditorLineNumbers'
>;

export function sourceEditorSettings(
	settings: SourceEditorSettings,
	text = false,
): Omit<EditorPresentationSettings, 'editorThemeId'> {
	return {
		text,
		wordWrap: text ? settings.textEditorWordWrap : settings.codeEditorWordWrap,
		showLineNumbers: text ? settings.textEditorLineNumbers : settings.codeEditorLineNumbers,
		fontSize: Number.parseInt(settings.codeEditorFontSize, 10) || 12,
		vimMode: settings.codeEditorVimMode,
	};
}

export interface WorkflowSourceViewDeps {
	loadEditorRuntime(): Promise<WorkflowEditorRuntimeModule>;
	editorSettings(): EditorPresentationSettings;
	onSave?(): void;
	text?: TextEditorOptions;
	markers?(): readonly WorkflowEditorMarker[];
}

function presentationSettings(read: () => EditorPresentationSettings): EditorPresentationSettings {
	return {
		get editorThemeId() {
			return read().editorThemeId;
		},
		get text() {
			return read().text;
		},
		get wordWrap() {
			return read().wordWrap;
		},
		get showLineNumbers() {
			return read().showLineNumbers;
		},
		get fontSize() {
			return read().fontSize;
		},
		get vimMode() {
			return read().vimMode;
		},
	};
}

export class WorkflowSourceView {
	editor = $state.raw<CodeEditorController | null>(null);
	loadError = $state<string | null>(null);
	#transfers = 0;
	#runtime: WorkflowEditorRuntimeModule | null = null;
	#load: Promise<void> | null = null;
	#disposed = false;

	readonly #settings = presentationSettings(() => this.deps.editorSettings());

	constructor(
		readonly buffer: WorkflowSourceBuffer,
		private readonly deps: WorkflowSourceViewDeps,
	) {}

	trackSettings(): void {
		this.deps.editorSettings();
	}
	ensureEditor(): Promise<void> {
		if (this.editor || this.#disposed) return Promise.resolve();
		this.#load ??= this.deps
			.loadEditorRuntime()
			.then((runtime) => {
				if (this.#disposed || this.editor) return;
				this.#runtime = runtime;
				this.editor = runtime.createWorkflowEditor(
					this.buffer,
					this.#settings,
					() => this.deps.onSave?.(),
					this.deps.text,
				);
				this.loadError = null;
				this.syncMarkers();
			})
			.catch((error: unknown) => {
				this.loadError = error instanceof Error ? error.message : String(error);
			})
			.finally(() => {
				this.#load = null;
			});
		return this.#load;
	}

	syncMarkers(): void {
		const editor = this.editor;
		const runtime = this.#runtime;
		if (!editor || !runtime || this.#disposed) return;
		runtime.setWorkflowEditorMarkers(editor, this.deps.markers?.() ?? []);
	}

	get transferGeneration(): number {
		return this.#transfers;
	}

	prepareRendererTransfer(): void {
		this.#transfers += 1;
		this.editor?.prepareRendererTransfer();
	}

	revealLine(line: number, column = 1): void {
		this.buffer.requestLocation(line, column);
		this.editor?.applyRequestedLocation();
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.editor?.dispose();
		this.editor = null;
		this.buffer.dispose();
	}
}
