import { describe, expect, it, vi } from 'vitest';
import type { WorkflowPreviewResponse, WorkflowRun, WorkflowRunDetail } from '$shared/workflow-types';
import {
	WorkflowBudgetExtension,
	type WorkflowBudgetSession,
} from '../runs/workflow-budget-extension.svelte.js';
import type { WorkflowRunAction } from '../runs/workflow-run-session.svelte.js';

function previewResponse(overrides: Partial<WorkflowPreviewResponse> = {}): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:synthetic-budget',
		bundleDigest: 'sha256:synthetic-review',
		inputsDigest: 'sha256:synthetic-inputs',
		semanticsVersion: 'synthetic-1',
		actions: [],
		forkPairs: [],
		requiresBypassConfirmation: false,
		budget: { maxLaunches: 15 },
		diagnostics: [],
		...overrides,
	};
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

function fakeSession() {
	const previews: { maxLaunches: number; journalVersion: number; signal: AbortSignal; reply: ReturnType<typeof deferred<WorkflowPreviewResponse>> }[] = [];
	const session = {
		run: { journalVersion: 3 } as WorkflowRun,
		active: true as boolean,
		pendingAction: null as WorkflowRunAction | null,
		detail: { budget: { launchesUsed: 5, maxLaunches: 5 } } as WorkflowRunDetail,
		previewBudget: vi.fn((maxLaunches: number, journalVersion: number, signal: AbortSignal) => {
			const reply = deferred<WorkflowPreviewResponse>();
			previews.push({ maxLaunches, journalVersion, signal, reply });
			return reply.promise;
		}),
		extendBudget: vi.fn(async () => true),
	} satisfies WorkflowBudgetSession;
	return { session, previews };
}

async function settle(): Promise<void> {
	await Promise.resolve();
	await Promise.resolve();
}

describe('workflow budget extension', () => {
	it('requires a current, successful preview before extending', async () => {
		const { session, previews } = fakeSession();
		const extension = new WorkflowBudgetExtension(session);
		expect(extension.total).toBe(15);
		expect(extension.canExtend).toBe(false);
		void extension.runPreview();
		expect(previews[0]).toMatchObject({ maxLaunches: 15, journalVersion: 3 });
		expect(extension.canExtend).toBe(false);
		previews[0].reply.resolve(previewResponse());
		await settle();
		expect(extension.canExtend).toBe(true);
		extension.total = 16;
		expect(extension.previewCurrent).toBe(false);
		expect(extension.canExtend).toBe(false);
		expect(await extension.extend()).toBe(false);
		expect(session.extendBudget).not.toHaveBeenCalled();
	});

	it('refuses previews with error diagnostics or refused fork pairs and requires bypass consent', async () => {
		const { session, previews } = fakeSession();
		const extension = new WorkflowBudgetExtension(session);
		void extension.runPreview();
		previews[0].reply.resolve(
			previewResponse({ diagnostics: [{ severity: 'error', code: 'WORKFLOW_SYNTHETIC', message: 'Refused' }] }),
		);
		await settle();
		expect(extension.canExtend).toBe(false);

		void extension.runPreview();
		previews[1].reply.resolve(
			previewResponse({ forkPairs: [{ sourceActionId: 'write', targetActionId: 'fix', status: 'refused' }] }),
		);
		await settle();
		expect(extension.canExtend).toBe(false);

		void extension.runPreview();
		previews[2].reply.resolve(
			previewResponse({
				requiresBypassConfirmation: true,
				diagnostics: [{ severity: 'warning', code: 'WORKFLOW_SYNTHETIC', message: 'Note' }],
			}),
		);
		await settle();
		expect(extension.canExtend).toBe(false);
		extension.confirmBypass = true;
		expect(extension.canExtend).toBe(true);
		expect(await extension.extend()).toBe(true);
		expect(session.extendBudget).toHaveBeenCalledWith(
			expect.objectContaining({ requiresBypassConfirmation: true }),
			3,
			true,
		);
	});

	it('aborts and drops a preview superseded by an edit, a newer preview or closing', async () => {
		const { session, previews } = fakeSession();
		const extension = new WorkflowBudgetExtension(session);
		void extension.runPreview();
		extension.total = 20;
		expect(previews[0].signal.aborted).toBe(true);
		previews[0].reply.resolve(previewResponse());
		await settle();
		expect(extension.preview).toBeNull();
		expect(extension.previewing).toBe(false);

		void extension.runPreview();
		void extension.runPreview();
		expect(previews[1].signal.aborted).toBe(true);
		previews[2].reply.resolve(previewResponse({ previewDigest: 'sha256:newer', budget: { maxLaunches: 20 } }));
		previews[1].reply.resolve(previewResponse({ previewDigest: 'sha256:older' }));
		await settle();
		expect(extension.preview?.response.previewDigest).toBe('sha256:newer');

		void extension.runPreview();
		extension.cancel();
		expect(previews[3].signal.aborted).toBe(true);
		previews[3].reply.resolve(previewResponse({ previewDigest: 'sha256:closed' }));
		await settle();
		expect(extension.preview?.response.previewDigest).toBe('sha256:newer');
		expect(extension.previewing).toBe(false);
	});

	it('binds the extension to the previewed journal version and refuses after drift', async () => {
		const { session, previews } = fakeSession();
		const extension = new WorkflowBudgetExtension(session);
		void extension.runPreview();
		previews[0].reply.resolve(previewResponse());
		await settle();
		session.run = { journalVersion: 4 } as WorkflowRun;
		expect(extension.previewCurrent).toBe(false);
		expect(await extension.extend()).toBe(false);

		void extension.runPreview();
		expect(previews[1].journalVersion).toBe(4);
		previews[1].reply.resolve(previewResponse({ previewDigest: 'sha256:v4' }));
		await settle();
		expect(await extension.extend()).toBe(true);
		expect(session.extendBudget).toHaveBeenCalledWith(
			expect.objectContaining({ previewDigest: 'sha256:v4' }),
			4,
			false,
		);
	});

	it('refuses to extend while another run action is pending or the run has stopped', async () => {
		const { session, previews } = fakeSession();
		const extension = new WorkflowBudgetExtension(session);
		void extension.runPreview();
		previews[0].reply.resolve(previewResponse());
		await settle();
		expect(extension.canExtend).toBe(true);
		session.pendingAction = 'decide';
		expect(extension.canExtend).toBe(false);
		session.pendingAction = null;
		session.active = false;
		expect(extension.canExtend).toBe(false);
		expect(extension.canPreview).toBe(false);
	});
});
