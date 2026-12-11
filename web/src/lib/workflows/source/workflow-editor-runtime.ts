import { StateEffect, StateField, type Extension, type Range } from '@codemirror/state';
import { Decoration, EditorView, keymap, type DecorationSet } from '@codemirror/view';
import {
	CodeEditorController,
	type CodeEditorViewState,
	type EditorPresentationSettings,
} from '$lib/files/editor/code-editor-controller.svelte.js';

export type WorkflowEditorMarkerKind = 'error' | 'warning' | 'trace';

export interface WorkflowEditorMarker {
	readonly from: number;
	readonly to: number;
	readonly kind: WorkflowEditorMarkerKind;
	readonly message: string;
}

const replaceMarkers = StateEffect.define<readonly WorkflowEditorMarker[]>();

function markerDecorations(
	markers: readonly WorkflowEditorMarker[],
	length: number,
	lineStart: (position: number) => number,
): DecorationSet {
	const ranges: Range<Decoration>[] = [];
	for (const marker of markers) {
		const from = Math.max(0, Math.min(marker.from, length));
		const to = Math.max(from, Math.min(marker.to, length));
		ranges.push(
			Decoration.line({
				class: `cm-workflow-line cm-workflow-line-${marker.kind}`,
				attributes: { 'data-workflow-marker': marker.kind },
			}).range(lineStart(from)),
		);
		if (to > from && marker.kind !== 'trace') {
			ranges.push(
				Decoration.mark({
					class: `cm-workflow-mark cm-workflow-mark-${marker.kind}`,
					attributes: { title: marker.message },
				}).range(from, to),
			);
		}
	}
	return Decoration.set(ranges, true);
}

const markerField = StateField.define<DecorationSet>({
	create: () => Decoration.none,
	update(value, transaction) {
		let next = value.map(transaction.changes);
		for (const effect of transaction.effects) {
			if (!effect.is(replaceMarkers)) continue;
			const doc = transaction.state.doc;
			next = markerDecorations(effect.value, doc.length, (position) => doc.lineAt(position).from);
		}
		return next;
	},
	provide: (field) => EditorView.decorations.from(field),
});

const markerTheme = EditorView.baseTheme({
	'.cm-workflow-line-error': { backgroundColor: 'hsl(var(--status-error) / 0.35)' },
	'.cm-workflow-line-warning': { backgroundColor: 'hsl(var(--status-warning) / 0.35)' },
	'.cm-workflow-line-trace': { backgroundColor: 'hsl(var(--accent) / 0.5)' },
	'.cm-workflow-mark-error': {
		textDecoration: 'underline wavy hsl(var(--destructive))',
		textUnderlineOffset: '3px',
	},
	'.cm-workflow-mark-warning': {
		textDecoration: 'underline wavy hsl(var(--status-warning-foreground))',
		textUnderlineOffset: '3px',
	},
});

function ownerExtensions(onSave: () => void): Extension {
	return [
		markerField,
		markerTheme,
		keymap.of([
			{
				key: 'Mod-s',
				preventDefault: true,
				run: () => {
					onSave();
					return true;
				},
			},
		]),
	];
}

export function createWorkflowEditor(
	view: CodeEditorViewState,
	settings: EditorPresentationSettings,
	onSave: () => void,
): CodeEditorController {
	return new CodeEditorController(view, settings, onSave, ownerExtensions(onSave));
}

export function setWorkflowEditorMarkers(
	controller: CodeEditorController,
	markers: readonly WorkflowEditorMarker[],
): void {
	controller.dispatchOwnerEffects([replaceMarkers.of(markers)]);
}

export type WorkflowEditorRuntimeModule = {
	createWorkflowEditor: typeof createWorkflowEditor;
	setWorkflowEditorMarkers: typeof setWorkflowEditorMarkers;
};
