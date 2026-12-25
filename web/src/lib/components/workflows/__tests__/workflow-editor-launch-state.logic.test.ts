import { expect, it, onTestFinished, vi } from 'vitest';
import {
	WORKFLOW_SEMANTICS,
	type WorkflowDefinition,
	type WorkflowDefinitionResponse,
} from '$shared/workflow-types';
import { workflowWorkspaceHarness } from '$lib/workflows/__tests__/workflow-workspace-harness';
import { SYNTHETIC_DIGEST, validateResponse } from '$lib/workflows/__tests__/workflow-fixtures';
import type { WorkflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-browser.svelte';
import {
	WorkflowEditorLaunchState,
	type WorkflowEditorLaunchSource,
} from '../workflow-editor-launch-state.svelte';

const linked = {
	definitionId: 'review',
	name: 'Synthetic review',
	revision: 1,
	bundleDigest: SYNTHETIC_DIGEST,
} satisfies WorkflowDefinition;
const latest = { ...linked, revision: 2, bundleDigest: 'sha256:new' };
const page = { definition: linked, revisions: [linked] };

async function setup() {
	const bundle = {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'workflow.py',
		files: { 'workflow.py': 'step = 1\n' },
	} as const;
	const { workspace: workflows } = workflowWorkspaceHarness({
		validate: async (request) => validateResponse({ draftRevision: request.draftRevision }),
	});
	workflows.setOwner('owner');
	const session = workflows.createDraftFromDefinition(linked, bundle);
	await session.validation.flush();
	const api = {
		list: vi.fn<WorkflowDefinitionApi['list']>(),
		detail: vi.fn<WorkflowDefinitionApi['detail']>().mockResolvedValue(page),
		bundle: vi.fn<WorkflowDefinitionApi['bundle']>(async (bundleDigest) => ({
			bundleDigest,
			bundle,
		})),
		validate: vi.fn<WorkflowDefinitionApi['validate']>(async (request) =>
			validateResponse({ draftRevision: request.draftRevision }),
		),
	} satisfies WorkflowDefinitionApi;
	const source = {
		workflows,
		workspace: { openWorkflowSurface: vi.fn() },
		notifications: { error: vi.fn() },
		session: () => session,
		presentation: () => 'mobile',
		visible: vi.fn(() => true),
		api,
	} satisfies WorkflowEditorLaunchSource;
	const launch = new WorkflowEditorLaunchState(source);
	onTestFinished(() => {
		launch.dispose();
		workflows.destroy();
	});
	return { launch, api, workflows, source, session };
}

it('rejects a different saved digest before requesting a definition', async () => {
	const { launch, api } = await setup();
	await launch.prepareSavedLaunch({ ...linked, bundleDigest: 'sha256:other' }, true);
	expect(api.detail).not.toHaveBeenCalled();
	expect(launch.savedLaunch).toBeNull();
});

it('stops at a repeated cursor even when the pages alternate', async () => {
	const { launch, api } = await setup();
	const head = { definition: latest, revisions: [] };
	api.detail
		.mockResolvedValueOnce({ ...head, nextCursor: 'a' })
		.mockResolvedValueOnce({ ...head, nextCursor: 'b' })
		.mockResolvedValueOnce({ ...head, nextCursor: 'a' });
	await launch.prepareSavedLaunch(linked, true);
	expect(api.detail.mock.calls.map((call) => call[1])).toEqual([undefined, 'a', 'b']);
	expect(api.bundle).not.toHaveBeenCalled();
	expect(launch.prepareUnavailable).toBe(true);
});

it('bounds distinct revision cursors to 1000 additional pages', async () => {
	const { launch, api } = await setup();
	api.detail.mockImplementation(async (_, cursor) => ({
		definition: latest,
		revisions: [],
		nextCursor: cursor === '1001' ? undefined : String(Number(cursor ?? 0) + 1),
	}));
	await launch.prepareSavedLaunch(linked, false);
	expect(api.detail).toHaveBeenCalledTimes(1001);
	expect(launch.prepareUnavailable).toBe(true);
	expect(api.bundle).not.toHaveBeenCalled();
});

it('treats blank cursors as exhaustion', async () => {
	const { launch, api } = await setup();
	api.detail.mockResolvedValueOnce({ definition: latest, revisions: [], nextCursor: '  ' });
	await launch.prepareSavedLaunch(linked, false);
	expect(api.detail).toHaveBeenCalledOnce();
	expect(launch.prepareUnavailable).toBe(true);
});

it('distinguishes a failed page from an absent revision and clears the error on retry', async () => {
	const { launch, api } = await setup();
	api.detail
		.mockResolvedValueOnce({ definition: latest, revisions: [], nextCursor: 'more' })
		.mockRejectedValueOnce(new Error('offline'));
	await launch.prepareSavedLaunch(linked, false);
	expect(launch.prepareError).toBe('offline');
	expect(launch.prepareUnavailable).toBe(false);
	await launch.prepareSavedLaunch(linked, false);
	expect(launch.prepareError).toBeNull();
	expect(launch.savedLaunch?.prepared.revision).toEqual(linked);
});

it.each(['dispose', 'cancelPreparation'] as const)(
	'%s aborts work and ignores late success',
	async (action) => {
		const { launch, api } = await setup();
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		api.detail.mockReturnValueOnce(pending.promise);
		const preparing = launch.prepareSavedLaunch(linked, true);
		launch[action]();
		expect(api.detail.mock.calls[0][2].aborted).toBe(true);
		expect(launch.preparing).toBe(false);
		pending.resolve(page);
		await preparing;
		expect(api.bundle).not.toHaveBeenCalled();
		expect(launch.prepareUnavailable).toBe(false);
		expect(launch.savedLaunch).toBeNull();
	},
);

it('does not clear the newer busy flag when superseded work finishes first', async () => {
	const { launch, api } = await setup();
	const first = Promise.withResolvers<WorkflowDefinitionResponse>();
	const second = Promise.withResolvers<WorkflowDefinitionResponse>();
	api.detail.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
	const old = launch.prepareSavedLaunch(linked, false);
	const current = launch.prepareSavedLaunch(linked, false);
	first.reject(new Error('late'));
	await old;
	expect(launch.preparing).toBe(true);
	expect(launch.prepareError).toBeNull();
	second.resolve(page);
	await current;
	expect(launch.preparing).toBe(false);
	expect(launch.savedLaunch?.earlier).toBe(false);
});

it('reloads a reviewed head into a new draft only while visible', async () => {
	const { launch, api, source, session, workflows } = await setup();
	api.detail.mockResolvedValueOnce({ definition: latest, revisions: [linked] });
	await launch.prepareSavedLaunch(linked, false);
	expect(launch.staleHead?.latest).toEqual(latest);
	source.visible.mockReturnValue(false);
	await launch.reloadLatest();
	expect(workflows.editorDraftId).toBeNull();
	source.visible.mockReturnValue(true);
	await launch.reloadLatest();
	expect(workflows.editorDraftId).not.toBe(session.id);
	expect(workflows.draft(workflows.editorDraftId!)?.published).toMatchObject({ revision: 2 });
	expect(launch.staleHead).toBeNull();
});
