import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type {
	CodeEditorController,
	EditorPresentationSettings,
} from '$lib/files/editor/code-editor-controller.svelte.js';
import type {
	WorkflowEditorMarker,
	WorkflowEditorRuntimeModule,
} from './workflow-editor-runtime.js';
import type { WorkflowSourceBuffer } from './workflow-source-buffer.svelte.js';

export type SourceEditorSettings = Pick<LocalSettingsStore,
	'codeEditorVimMode' | 'codeEditorWordWrap' | 'codeEditorLineNumbers' | 'codeEditorFontSize'>;

export function sourceEditorSettings(
	settings: SourceEditorSettings,
	forceWrap = false,
): Omit<EditorPresentationSettings, 'editorThemeId'> {
	return {
		wordWrap: forceWrap || settings.codeEditorWordWrap,
		showLineNumbers: settings.codeEditorLineNumbers,
		fontSize: Number.parseInt(settings.codeEditorFontSize, 10) || 12,
		vimMode: settings.codeEditorVimMode,
	};
}

export interface WorkflowSourceViewDeps {
	loadEditorRuntime(): Promise<WorkflowEditorRuntimeModule>;
	editorSettings(): EditorPresentationSettings;
	onSave?(): void;
	markers?(): readonly WorkflowEditorMarker[];
}

function presentationSettings(
	read: () => EditorPresentationSettings,
	narrowLayout: () => boolean,
): EditorPresentationSettings {
	return {
		get editorThemeId() {
			return read().editorThemeId;
		},
		get wordWrap() {
			return read().wordWrap || narrowLayout();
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
	#narrowLayout = false;
	readonly #settings = presentationSettings(
		() => this.deps.editorSettings(),
		() => this.#narrowLayout,
	);

	constructor(
		readonly buffer: WorkflowSourceBuffer,
		private readonly deps: WorkflowSourceViewDeps,
	) {}

	setNarrowLayout(narrow: boolean): void {
		if (this.#narrowLayout === narrow) return;
		this.#narrowLayout = narrow;
		this.editor?.reconfigure();
	}

	ensureEditor(): Promise<void> {
		if (this.editor || this.#disposed) return Promise.resolve();
		this.#load ??= this.deps
			.loadEditorRuntime()
			.then((runtime) => {
				if (this.#disposed || this.editor) return;
				this.#runtime = runtime;
				this.editor = runtime.createWorkflowEditor(this.buffer, this.#settings, () =>
					this.deps.onSave?.(),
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
