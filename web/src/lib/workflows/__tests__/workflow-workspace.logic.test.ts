import { describe, expect, it } from 'vitest';
import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '../drafts/workflow-draft-storage.js';
import type { WorkflowRunViewSnapshot } from '../runs/workflow-run-session.svelte.js';
import { WorkflowWorkspace } from '../workflow-workspace.svelte.js';
import { workflowEditorSurface, workflowRunSurface } from '$lib/workspace/surface-types.js';

function harness() {
	const drafts = new Map<string, string>();
	const views = new Map<string, WorkflowRunViewSnapshot>();
	const draftStorage: WorkflowDraftStorage = {
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return true;
		},
		remove: (draftId) => drafts.delete(draftId),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const deps: ConstructorParameters<typeof WorkflowWorkspace>[0] = {
		validate: never,
		simulate: never,
		loadEditorRuntime: never,
		draftStorage,
		runViewStorage: {
			read: (runId) => views.get(runId) ?? null,
			write: (runId, snapshot) => views.set(runId, snapshot),
			remove: (runId) => views.delete(runId),
			removeAll: () => views.clear(),
		},
		runApi: {
			getRun: never,
			getBundle: never,
			decide: never,
			stop: never,
			retry: never,
			abandon: never,
			archive: never,
			previewBudget: never,
			extendBudget: never,
		},
		listRuns: never,
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
	};
	return { workspace: new WorkflowWorkspace(deps), deps, drafts, views };
}

describe('workflow workspace ownership', () => {
	it('restores persisted drafts only after the owner is known and only for that owner', () => {
		const first = harness();
		first.workspace.setOwner('owner-a');
		const draft = first.workspace.createDraft();
		draft.source.replaceContent('return workflow { name = "Private draft" }');
		first.workspace.persistAll();
		first.workspace.destroy();

		const reload = new WorkflowWorkspace(first.deps);
		reload.restoreSurfaces([workflowEditorSurface(draft.id)]);
		expect(reload.draft(draft.id)).toBeNull();
		reload.setOwner('owner-a');
		expect(reload.draft(draft.id)?.source.content).toContain('Private draft');
		reload.destroy();

		const other = new WorkflowWorkspace(first.deps);
		other.restoreSurfaces([workflowEditorSurface(draft.id)]);
		other.setOwner('owner-b');
		expect(other.draft(draft.id)).toBeNull();
		expect(first.drafts.has(draft.id)).toBe(false);
	});

	it('purges drafts, run views and sessions when the signed-in owner changes', () => {
		const { workspace, drafts, views } = harness();
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		workspace.restoreSurfaces([workflowRunSurface('run-synthetic')]);
		workspace.run('run-synthetic')?.traceView.select('op-1');
		expect(drafts.size).toBe(1);
		expect(views.size).toBe(1);
		workspace.setOwner(null);
		expect(workspace.draft(draft.id)).not.toBeNull();
		workspace.setOwner('owner-b');
		expect(workspace.draft(draft.id)).toBeNull();
		expect(workspace.run('run-synthetic')).toBeNull();
		expect(drafts.size).toBe(0);
		expect(views.size).toBe(0);
	});
});

describe('workflow source import', () => {
	it('creates a new local draft with only the imported source', () => {
		const { workspace, drafts } = harness();
		workspace.setOwner('owner-a');
		const existing = workspace.createDraft();
		const bundle = {
			entry: 'flows/main.lua',
			files: {
				'flows/main.lua': 'return workflow { name = "Imported synthetic" }\n',
				'flows/lib/helper.lua': '﻿-- helper\r\nreturn {}\r\n',
			},
		};
		const imported = workspace.importDraft(bundle);
		expect(imported.id).not.toBe(existing.id);
		expect(imported.bundle).toEqual(bundle);
		expect(imported.dirty).toBe(false);
		expect(imported.manifest).toBeNull();
		expect(imported.scenario.presetId).toBeNull();
		expect(imported.scenario.fixtures).toEqual([]);
		const stored = JSON.parse(drafts.get(imported.id)!);
		expect(stored).toMatchObject({
			ownerKey: 'owner-a',
			title: '',
			published: null,
			manifest: null,
			scenario: { presetId: null, inputs: {}, fixtures: [] },
		});
		expect(existing.bundle.entry).not.toBe(bundle.entry);
		workspace.destroy();
	});

	it('keeps untouched CRLF entry bytes through reload and publication, and follows edits', () => {
		const first = harness();
		first.workspace.setOwner('owner-a');
		const bundle = {
			entry: 'main.lua',
			files: {
				'main.lua': '-- synthetic entry\r\nreturn workflow { name = "Imported CRLF" }\r\n',
				'lib/helper.lua': 'return {}\r\n',
			},
		};
		const imported = first.workspace.importDraft(bundle);
		expect(imported.bundle).toEqual(bundle);
		first.workspace.persistAll();
		first.workspace.destroy();

		const reload = new WorkflowWorkspace(first.deps);
		reload.setOwner('owner-a');
		reload.restoreSurfaces([workflowEditorSurface(imported.id)]);
		const restored = reload.draft(imported.id)!;
		expect(restored.bundle).toEqual(bundle);

		const edited = '-- synthetic entry\r\nreturn workflow { name = "Edited CRLF" }\r\n';
		restored.source.replaceContent(edited);
		expect(restored.bundle.files['main.lua']).toBe(edited);
		expect(restored.bundle.files['lib/helper.lua']).toBe(bundle.files['lib/helper.lua']);
		restored.setPublished({ definitionId: 'definition-synthetic', revision: 1 });
		expect(restored.bundle.files['main.lua']).toBe(edited);
		expect(restored.dirty).toBe(false);
		reload.destroy();
	});
});
