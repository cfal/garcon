import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowPublishRequest } from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { WORKFLOW_REVIEW_STARTER } from '$lib/workflows/simulation/workflow-presets.js';
import { validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import WorkflowEditorToolbarTestHost from './WorkflowEditorToolbarTestHost.svelte';

afterEach(cleanup);

type SessionDeps = ConstructorParameters<typeof WorkflowDraftSession>[1];

function session(
	write: () => 'saved' | 'failed' = () => 'saved',
	manifest: SessionDeps['manifest'] = undefined,
	extra: Partial<SessionDeps> = {},
) {
	const never = () => new Promise<never>(() => undefined);
	return new WorkflowDraftSession(
		{
			version: 1,
			draftId: 'draft-toolbar',
			ownerKey: 'owner',
			title: '',
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'workflow.py',
			helpers: {},
			content: WORKFLOW_REVIEW_STARTER,
			baseline: WORKFLOW_REVIEW_STARTER,
			scenario: { presetId: null, inputs: { topic: 'Synthetic' }, fixtures: [] },
			trace: { view: 'graph', selectedId: null, camera: null },
			pane: 'source',
			sourceRatio: 0.5,
			published: null,
			manifest: manifest
				? {
						executorId: 'local',
						projectPath: '/synthetic',
						rootPath: null,
						entry: 'workflow.py',
						helpers: [],
						captured: null,
					}
				: null,
		},
		{
			validate: async (request) => validateResponse({ draftRevision: request.draftRevision }),
			simulate: never,
			storage: { read: () => null, write, remove: () => undefined, removeAll: () => undefined },
			receiptStorage: new MemoryIntentReceiptStorage(),
			editorSettings: () => ({
				editorThemeId: 'standard-light',
				wordWrap: false,
				showLineNumbers: true,
				fontSize: 12,
			}),
			loadEditorRuntime: never,
			validationDelayMs: 0,
			persistDelayMs: 0,
			manifest,
			...extra,
		},
	);
}

describe('WorkflowEditorToolbar', () => {
	it('closes an open dialog when the surface is hidden and does not reopen it on return', async () => {
		const draft = session();
		const rendered = render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Publish' }));
		expect(await screen.findByRole('dialog', { name: 'Publish workflow' })).toBeTruthy();
		await rendered.rerender({ session: draft, visible: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await rendered.rerender({ session: draft, visible: true });
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.queryByRole('dialog')).toBeNull();
		draft.dispose();
	});

	it('surfaces a draft that could not be saved in this browser', async () => {
		const draft = session(() => 'failed');
		render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		draft.persistNow();
		expect((await screen.findByRole('alert')).textContent).toContain('could not be saved');
		draft.dispose();
	});
});

describe('WorkflowEditorToolbar capture status', () => {
	it('reports a missing or failed capture instead of a permanent check', async () => {
		const capture = Promise.withResolvers<never>();
		const draft = session(() => 'saved', {
			capture: () => capture.promise,
			resolveRoot: async () => '/synthetic',
			documents: () => [],
		});
		render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		const status = document.querySelector('[data-workflow-validation-status]');
		expect(status?.textContent?.trim()).toBe('Not captured');
		const attempt = draft.manifest!.capture();
		await waitFor(() => expect(status?.textContent?.trim()).toBe('Capturing…'));
		capture.reject(new Error('Synthetic executor offline'));
		await attempt;
		await waitFor(() => expect(status?.textContent?.trim()).toBe('Capture failed'));
		expect(screen.getByRole('button', { name: 'Check' })).toHaveProperty('disabled', true);
		draft.dispose();
	});
});

describe('WorkflowEditorToolbar publish recovery', () => {
	function committingPublisher(failures: unknown[]) {
		const committed = new Map<string, number>();
		const requests: WorkflowPublishRequest[] = [];
		const publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => {
			requests.push(request);
			if (!committed.has(request.requestId)) committed.set(request.requestId, committed.size + 1);
			const failure = failures.shift();
			if (failure) throw failure;
			return {
				definitionId: request.definitionId,
				revision: 1,
				name: request.name,
				bundleDigest: 'sha256:synthetic-review',
			};
		});
		return { committed, requests, publishDefinition };
	}

	function element(selector: string): HTMLElement {
		const found = document.querySelector<HTMLElement>(selector);
		if (!found) throw new Error(`missing ${selector}`);
		return found;
	}

	async function openPublish(draft: WorkflowDraftSession): Promise<HTMLInputElement> {
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Publish' }));
		const dialog = await screen.findByRole('dialog', { name: 'Publish workflow' });
		return dialog.querySelector('input:not([type])') as HTMLInputElement;
	}

	it('retries an unknown publish only with its original name and after reopening', async () => {
		const server = committingPublisher([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const draft = session(() => 'saved', undefined, { publishDefinition: server.publishDefinition });
		const rendered = render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		const name = await openPublish(draft);
		await fireEvent.input(name, { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-publish-submit]'));
		await waitFor(() =>
			expect(element('[data-workflow-publish-uncertain]').dataset.workflowPublishRecovery).toBe('retry'),
		);
		await rendered.rerender({ session: draft, visible: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await rendered.rerender({ session: draft, visible: true });

		const reopened = await openPublish(draft);
		expect(reopened.value).toBe('Synthetic review');
		await fireEvent.input(reopened, { target: { value: 'Renamed review' } });
		expect(element('[data-workflow-publish-uncertain]').dataset.workflowPublishRecovery).toBe('blocked');
		expect(element('[data-workflow-publish-submit]')).toHaveProperty('disabled', true);
		await fireEvent.input(reopened, { target: { value: 'Synthetic review' } });
		expect(element('[data-workflow-publish-submit]').textContent?.trim()).toBe('Retry publish');
		await fireEvent.click(element('[data-workflow-publish-submit]'));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(server.requests[1]).toEqual(server.requests[0]);
		expect(server.committed.size).toBe(1);
		draft.dispose();
	});

	it('does not publish when this browser cannot record the receipt', async () => {
		const server = committingPublisher([]);
		const receiptStorage = new MemoryIntentReceiptStorage();
		receiptStorage.refuseWrites = true;
		const draft = session(() => 'saved', undefined, {
			publishDefinition: server.publishDefinition,
			receiptStorage,
		});
		render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		const name = await openPublish(draft);
		await fireEvent.input(name, { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-publish-submit]'));
		await waitFor(() => expect(document.querySelector('[data-workflow-publish-refused]')).not.toBeNull());
		expect(server.publishDefinition).not.toHaveBeenCalled();
		draft.dispose();
	});

	it('clears an earlier refusal as soon as publishing is submitted again', async () => {
		const reply = Promise.withResolvers<void>();
		const server = committingPublisher([]);
		const publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => {
			await reply.promise;
			return server.publishDefinition(request);
		});
		const receiptStorage = new MemoryIntentReceiptStorage();
		receiptStorage.refuseWrites = true;
		const draft = session(() => 'saved', undefined, { publishDefinition, receiptStorage });
		render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		const name = await openPublish(draft);
		await fireEvent.input(name, { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-publish-submit]'));
		await waitFor(() => expect(document.querySelector('[data-workflow-publish-refused]')).not.toBeNull());
		receiptStorage.refuseWrites = false;
		await fireEvent.click(element('[data-workflow-publish-submit]'));
		await waitFor(() => expect(publishDefinition).toHaveBeenCalledTimes(1));
		expect(document.querySelector('[data-workflow-publish-refused]')).toBeNull();
		reply.resolve();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		draft.dispose();
	});
});
