import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PullRequestConnection } from '$shared/pull-request-browser';
import type { EnablePullRequestTriggerRequest, PullRequestTriggerPreviewResponse, PullRequestTriggerView, PullRequestWorkflowPostResponse } from '$shared/pull-request-trigger';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent } from '$lib/workflows/launch/workflow-launch.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import WorkflowPullRequestTriggerDialog from '../WorkflowPullRequestTriggerDialog.svelte';
import WorkflowPullRequestPostStatus from '../WorkflowPullRequestPostStatus.svelte';
import WorkflowPullRequestTriggerSetup from '../WorkflowPullRequestTriggerSetup.svelte';

vi.mock('$lib/context', async (original) => {
	const receipts = new MemoryIntentReceiptStorage();
	return {
		...await original<typeof import('$lib/context')>(),
		getExecutors: () => ({ executors: [{ id: 'remote-test', label: 'Test executor' }], isReady: () => true }),
		getModelCatalog: () => ({ forExecutor: () => ({
			getSelectableAgents: () => ['shell'], getAgentLabel: () => 'Shell', refreshIfStale: async () => {},
		}) }),
		getWorkspaceContext: () => ({ current: null }),
		getWorkflowWorkspace: () => ({ publishedStartReceipt: () => new WorkflowIntentReceipt(receipts, 'published-test', parseStartIntent) }),
	};
});

const endpoint = '/api/v1/pull-requests/triggers';
const prepared: WorkflowPreparedRevision = {
	revision: { definitionId: 'definition-test', revision: 2, name: 'Test workflow', bundleDigest: 'sha256:bundle' },
	bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 'return {}' } },
	program: { name: 'Test workflow', inputs: {}, actions: [] },
	diagnostics: [],
};
const connection: PullRequestConnection = {
	id: 'connection-test', executorId: 'remote-test', projectPath: '/synthetic/checkout',
	repository: { host: 'github.example.test', nameWithOwner: 'example/project' },
	url: 'https://github.example.test/example/project', viewerLogin: 'test-reviewer', updatedAt: '2026-12-11T00:00:00Z',
	scan: { status: 'ok', scannedAt: '2026-12-11T00:00:00Z', message: null },
};
const response: PullRequestTriggerPreviewResponse = {
	configDigest: 'sha256:grant-a', postingActor: { login: 'test-reviewer', id: 'actor-a' }, pulls: [],
	preview: {
		previewDigest: 'sha256:plan', bundleDigest: 'sha256:bundle', inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/3 monty-1.7.0', budget: { maxLaunches: 1 },
		requiresBypassConfirmation: false, actions: [], diagnostics: [],
	},
};
const fetcher = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();

beforeEach(() => { fetcher.mockReset(); vi.stubGlobal('fetch', fetcher); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function enable() { return screen.getByRole('button', { name: 'Enable trigger' }); }
function runConsent() { return screen.getByRole('checkbox', { name: /^Approve future eligible heads/ }); }
function postConsent() { return screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }); }

async function previewButton(): Promise<HTMLElement> {
	const preview = screen.getByRole('button', { name: 'Preview' });
	await waitFor(() => expect(preview).toHaveProperty('disabled', false));
	return preview;
}

async function preparePosting(): Promise<HTMLElement> {
	render(WorkflowPullRequestTriggerDialog, { prepared, connections: [connection], onclose: vi.fn() });
	await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'shell' } });
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Include GitHub comments in the preview' }));
	const preview = await previewButton();
	await fireEvent.click(preview);
	await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
	return preview;
}

const activeTrigger: PullRequestTriggerView = {
	id: 'trigger-test', generation: 3, enabled: true, baselineEstablished: true, pendingClaim: false, remainingFirings: 10,
	config: {
		connectionId: connection.id, definitionId: prepared.revision.definitionId, revision: prepared.revision.revision,
		target: { executorId: connection.executorId, projectPath: connection.projectPath, agentId: 'shell' },
		budget: { maxLaunches: 1 }, fixedInputs: {}, eventInputs: {},
		filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
		debounceMinutes: 1, dailyLimit: 3, maxFirings: 10,
	},
};
const pausedTrigger = { ...activeTrigger, generation: 4, enabled: false };

async function showActiveTrigger(): Promise<HTMLElement> {
	fetcher.mockResolvedValueOnce(Response.json({ trigger: activeTrigger }));
	render(WorkflowPullRequestTriggerDialog, { prepared, connections: [connection], onclose: vi.fn() });
	await screen.findByText(/Enabled, waiting for changes/);
	return screen.getByRole('button', { name: 'Pause trigger' });
}

describe('workflow pull request consent', () => {
	it('previews one manual run with the selected observed head and never enables a trigger or posts', async () => {
		const head = 'a'.repeat(40);
		const onstarted = vi.fn();
		const ready: WorkflowPreparedRevision = { ...prepared, program: {
			name: 'Test workflow', inputs: { repository: 'text', number: 'number', observed_head: 'text' }, actions: [],
		} };
		fetcher.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(Response.json({ connection, pulls: [
				{ number: 42, title: 'Synthetic change', state: 'open', headRefOid: head },
				{ number: 43, title: 'Closed change', state: 'closed', headRefOid: head },
			] }))
			.mockResolvedValueOnce(Response.json(response.preview))
			.mockResolvedValueOnce(Response.json({ run: {
				runId: 'run-test', name: 'Test workflow', origin: { kind: 'manual' }, status: 'running', journalVersion: 1,
				archived: false, isDraftTest: false, bundleDigest: 'sha256:bundle', createdAt: connection.updatedAt, updatedAt: connection.updatedAt,
			} }));
		render(WorkflowPullRequestTriggerDialog, { prepared: ready, connections: [connection], onstarted, onclose: vi.fn() });
		expect(screen.getByRole('combobox', { name: 'Executor' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('textbox', { name: 'Folder' })).toHaveProperty('readOnly', true);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'shell' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Load open pull requests' }));
		const picker = await screen.findByRole('combobox', { name: 'Pull request' });
		expect(screen.queryByRole('option', { name: /Closed change/ })).toBeNull();
		await fireEvent.change(picker, { target: { value: '42' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Run once' }));
		await screen.findByRole('dialog', { name: /Run Test workflow revision 2 for example\/project #42/ });
		const start = screen.getByRole('button', { name: 'Start live run' });
		expect(start).toHaveProperty('disabled', true);
		await fireEvent.click(await previewButton());
		await waitFor(() => expect(start).toHaveProperty('disabled', false));
		const launch = {
			source: { published: { definitionId: 'definition-test', revision: 2 } },
			inputs: { repository: connection.repository.nameWithOwner, number: 42, observed_head: head },
			target: { executorId: connection.executorId, projectPath: connection.projectPath, agentId: 'shell' },
			budget: { maxLaunches: 1 },
		};
		expect(fetcher.mock.calls[2][0]).toBe('/api/v1/workflows/preview');
		expect(JSON.parse(String(fetcher.mock.calls[2][1].body))).toEqual(launch);
		await fireEvent.click(start);
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-test', origin: { kind: 'manual' } })));
		expect(fetcher.mock.calls[3][0]).toBe('/api/v1/workflows/runs');
		expect(JSON.parse(String(fetcher.mock.calls[3][1].body))).toEqual({
			...launch, previewDigest: response.preview.previewDigest, confirmBypass: false, requestId: expect.any(String),
		});
		expect(fetcher).toHaveBeenCalledTimes(4);
	});

	it.each([null, '', '   '])('requires a signed-in viewer and a new confirmation after refresh (%j)', async (viewerLogin) => {
		const legacy = { ...connection, legacyReview: true };
		fetcher.mockResolvedValueOnce(Response.json({ connections: [{ ...legacy, viewerLogin }] }))
			.mockResolvedValueOnce(Response.json({ connections: [legacy] }));
		render(WorkflowPullRequestTriggerSetup, { prepared, onclose: vi.fn() });
		await screen.findByText(/^Sign in to GitHub on this executor/);
		expect(screen.queryByRole('checkbox', { name: /^Hand over/ })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Hand over connection' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		expect(await screen.findByRole('checkbox', { name: /^Hand over/ })).toHaveProperty('checked', false);
		expect(screen.getByRole('button', { name: 'Hand over connection' })).toHaveProperty('disabled', true);
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			['/api/v1/pull-requests', 'GET'], ['/api/v1/pull-requests', 'GET'],
		]);
	});

	it('invalidates same-revision viewer consent and ignores an old account response while pending', async () => {
		const legacy = { ...connection, legacyReview: true as const };
		const changed = { ...legacy, viewerLogin: 'second-reviewer' };
		const other = { ...legacy, id: 'other-connection' };
		const onconnectionchanged = vi.fn();
		const props = { prepared, connections: [legacy, other], onconnectionchanged, onclose: vi.fn() };
		const view = render(WorkflowPullRequestTriggerDialog, props);
		const checkbox = () => screen.getByRole('checkbox', { name: /^Hand over/ });
		const submit = () => screen.getByRole('button', { name: 'Hand over connection' });
		const picker = () => screen.getByRole('combobox', { name: 'Repository connection' });
		await fireEvent.click(checkbox());
		expect(submit()).toHaveProperty('disabled', false);
		await fireEvent.change(picker(), { target: { value: other.id } });
		expect(checkbox()).toHaveProperty('checked', false);
		await fireEvent.change(picker(), { target: { value: legacy.id } });
		await fireEvent.click(checkbox());
		await view.rerender({ ...props, connections: [changed, other] });
		expect(checkbox()).toHaveProperty('checked', false);
		expect(submit()).toHaveProperty('disabled', true);
		await fireEvent.click(submit());
		expect(fetcher).not.toHaveBeenCalled();

		const reply = Promise.withResolvers<Response>();
		fetcher.mockReturnValueOnce(reply.promise);
		await fireEvent.click(checkbox());
		await fireEvent.click(submit());
		expect(picker()).toHaveProperty('disabled', true);
		expect(JSON.parse(String(fetcher.mock.calls[0][1].body))).toEqual({
			connectionId: changed.id, expectedUpdatedAt: changed.updatedAt, expectedViewerLogin: changed.viewerLogin, confirm: true,
		});
		await view.rerender(props);
		reply.resolve(Response.json({ connection: { ...connection, viewerLogin: changed.viewerLogin } }));
		await waitFor(() => expect(picker()).toHaveProperty('disabled', false));
		expect(onconnectionchanged).not.toHaveBeenCalled();
		expect(checkbox()).toHaveProperty('checked', false);
		expect(submit()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(1);
	});

	it('hands over a legacy connection only on explicit confirmation and uses a read after a lost reply', async () => {
		const legacy = { ...connection, legacyReview: true };
		fetcher.mockResolvedValueOnce(Response.json({ connections: [legacy] }))
			.mockRejectedValueOnce(new TypeError('Lost reply'))
			.mockResolvedValueOnce(Response.json({ connections: [connection] }))
			.mockResolvedValueOnce(Response.json({ trigger: null }));
		render(WorkflowPullRequestTriggerSetup, { prepared, onclose: vi.fn() });
		const handover = await screen.findByRole('button', { name: 'Hand over connection' });
		expect(handover).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Hand over this repository connection without enabling a workflow.' }));
		await fireEvent.click(handover);
		await screen.findByText(/^The connection may already have been handed over/);
		expect(screen.queryByRole('button', { name: 'Hand over connection' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByRole('combobox', { name: 'Agent' });
		await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(4));
		expect(fetcher.mock.calls.map(([url, options]) => [url, options.method ?? 'GET'])).toEqual([
			['/api/v1/pull-requests', 'GET'], ['/api/v1/pull-requests/connections/handover', 'POST'],
			['/api/v1/pull-requests', 'GET'], [`${endpoint}?connectionId=${connection.id}`, 'GET'],
		]);
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body))).toEqual({ connectionId: connection.id, expectedUpdatedAt: connection.updatedAt, expectedViewerLogin: connection.viewerLogin, confirm: true });
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('keeps handover read-only after a failed refresh and requires fresh confirmation if the connection is still legacy', async () => {
		const legacy = { ...connection, legacyReview: true };
		const refreshed = { ...legacy, updatedAt: '2026-12-11T01:00:00Z' };
		const confirmation = 'Hand over this repository connection without enabling a workflow.';
		const handover = () => screen.getByRole('button', { name: 'Hand over connection' });
		const refresh = () => screen.getByRole('button', { name: 'Refresh' });
		const unknown = /^The connection may already have been handed over/;
		fetcher.mockResolvedValueOnce(Response.json({ connections: [legacy] }))
			.mockRejectedValueOnce(new TypeError('Lost handover reply'))
			.mockRejectedValueOnce(new TypeError('Refresh unavailable'))
			.mockResolvedValueOnce(Response.json({ connections: [refreshed] }))
			.mockResolvedValueOnce(Response.json({ connection }))
			.mockResolvedValueOnce(Response.json({ trigger: null }));
		render(WorkflowPullRequestTriggerSetup, { prepared, onclose: vi.fn() });
		await screen.findByRole('button', { name: 'Hand over connection' });
		await fireEvent.click(handover());
		expect(fetcher).toHaveBeenCalledTimes(1);
		await fireEvent.click(screen.getByRole('checkbox', { name: confirmation }));
		await fireEvent.click(handover());
		await screen.findByText(unknown);
		await fireEvent.click(refresh());
		await waitFor(() => expect(refresh()).toHaveProperty('disabled', false));
		expect(screen.getByRole('alert').textContent).toMatch(unknown);
		expect(screen.queryByRole('checkbox', { name: confirmation })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Hand over connection' })).toBeNull();
		expect(screen.getByRole('combobox', { name: 'Repository connection' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);

		await fireEvent.click(refresh());
		const checkbox = await screen.findByRole('checkbox', { name: confirmation });
		expect(checkbox).toHaveProperty('checked', false);
		expect(handover()).toHaveProperty('disabled', true);
		expect(screen.queryByRole('alert')).toBeNull();
		await fireEvent.click(checkbox);
		await fireEvent.click(handover());
		await screen.findByRole('combobox', { name: 'Agent' });
		await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(6));
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			['/api/v1/pull-requests', 'GET'], ['/api/v1/pull-requests/connections/handover', 'POST'],
			['/api/v1/pull-requests', 'GET'], ['/api/v1/pull-requests', 'GET'],
			['/api/v1/pull-requests/connections/handover', 'POST'], [`${endpoint}?connectionId=${connection.id}`, 'GET'],
		]);
		expect(JSON.parse(String(fetcher.mock.calls[4][1].body))).toEqual({
			connectionId: connection.id, expectedUpdatedAt: refreshed.updatedAt, expectedViewerLogin: refreshed.viewerLogin, confirm: true,
		});
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('sends the exact remote revision and config only after both consents, tied to the newest preview actor', async () => {
		const second = { ...response, configDigest: 'sha256:grant-b', postingActor: { login: 'test-reviewer', id: 'actor-b' } };
		fetcher.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(Response.json(response))
			.mockResolvedValueOnce(Response.json(second));
		const preview = await preparePosting();
		await screen.findByText('GitHub account: test-reviewer (ID actor-a)');
		await fireEvent.click(runConsent());
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(postConsent());
		expect(enable()).toHaveProperty('disabled', false);

		await fireEvent.click(preview);
		await screen.findByText('GitHub account: test-reviewer (ID actor-b)');
		expect(runConsent()).toHaveProperty('checked', false);
		expect(postConsent()).toHaveProperty('checked', false);
		await fireEvent.click(postConsent());
		expect(enable()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(3);
		await fireEvent.click(runConsent());

		const [previewUrl, previewInit] = fetcher.mock.calls[2];
		expect(previewUrl).toBe(`${endpoint}/preview`);
		const config: EnablePullRequestTriggerRequest['config'] = JSON.parse(String(previewInit.body));
		expect(config).toMatchObject({
			connectionId: connection.id, definitionId: prepared.revision.definitionId, revision: 2, postToGithub: true,
			target: { executorId: connection.executorId, projectPath: connection.projectPath, agentId: 'shell' },
		});
		fetcher.mockResolvedValueOnce(Response.json({ trigger: {
			id: 'trigger-test', config, generation: 1, enabled: true, baselineEstablished: false, pendingClaim: false, remainingFirings: 10,
		} }));
		await fireEvent.click(enable());
		await screen.findByText(/Setting up the baseline/);
		const [enableUrl, enableInit] = fetcher.mock.calls[3];
		expect(enableUrl).toBe(`${endpoint}/enable`);
		expect(enableInit.method).toBe('POST');
		expect(JSON.parse(String(enableInit.body))).toEqual({ config, configDigest: second.configDigest, confirmGithubPosting: true });
	});

	it('uses the current generation to pause and the new generation to replace the trigger', async () => {
		const pause = await showActiveTrigger();
		fetcher.mockResolvedValueOnce(Response.json({ trigger: pausedTrigger }))
			.mockResolvedValueOnce(Response.json(response))
			.mockResolvedValueOnce(Response.json({ trigger: { ...activeTrigger, generation: 5 } }));
		await fireEvent.click(pause);
		await screen.findByText(/^Paused/);
		const [url, init] = fetcher.mock.calls[1];
		expect(url).toBe(`${endpoint}/pause`);
		expect(JSON.parse(String(init.body))).toEqual({ triggerId: activeTrigger.id, expectedGeneration: 3 });

		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'shell' } });
		await fireEvent.click(await previewButton());
		await fireEvent.click(await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ }));
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const [enableUrl, enableInit] = fetcher.mock.calls[3];
		expect(enableUrl).toBe(`${endpoint}/enable`);
		expect(JSON.parse(String(enableInit.body))).toEqual({
			config: JSON.parse(String(fetcher.mock.calls[2][1].body)), configDigest: response.configDigest, expectedGeneration: 4,
		});
	});

	it('locks changes after a lost pause reply until a read-only refresh reconciles the trigger', async () => {
		const pause = await showActiveTrigger();
		fetcher.mockRejectedValueOnce(new TypeError('Lost reply'))
			.mockResolvedValueOnce(Response.json({ trigger: pausedTrigger }));
		await fireEvent.click(pause);
		await screen.findByText(/^The change may have been applied/);
		const selector = screen.getByRole('combobox', { name: 'Repository connection' });
		for (const control of [selector, pause, enable(), screen.getByRole('button', { name: 'Preview' })]) {
			expect(control).toHaveProperty('disabled', true);
		}
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByText(/^Paused/);
		expect(selector).toHaveProperty('disabled', false);
		expect(fetcher.mock.calls.map(([url, init]) => [init.method ?? 'GET', url])).toEqual([
			['GET', `${endpoint}?connectionId=${connection.id}`],
			['POST', `${endpoint}/pause`],
			['GET', `${endpoint}?connectionId=${connection.id}`],
		]);
	});

	it('refuses posting without a verified actor and clears both consents after editing the config', async () => {
		fetcher.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(Response.json({ ...response, postingActor: null }))
			.mockResolvedValueOnce(Response.json(response));
		const preview = await preparePosting();
		await screen.findByText(/No authenticated posting account was confirmed/);
		await fireEvent.click(runConsent());
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(preview);
		await screen.findByRole('checkbox', { name: /^Allow this account to post completed results/ });
		await fireEvent.click(runConsent());
		await fireEvent.click(postConsent());
		expect(enable()).toHaveProperty('disabled', false);
		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), { target: { value: '3' } });
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(screen.queryByRole('checkbox', { name: /^Allow this account to post completed results/ })).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(3);
	});
});

describe('workflow pull request posting status', () => {
	const origin = { kind: 'pullRequest', triggerId: 'trigger-test', claimId: 'claim-test', repoId: connection.id, prNumber: 42, observedHead: 'a'.repeat(40) } as const;
	const unknown: NonNullable<PullRequestWorkflowPostResponse['post']> = {
		status: 'unknown', actor: response.postingActor, message: 'Reply lost', postedAt: null, commentUrl: null,
	};
	const abandoned: NonNullable<PullRequestWorkflowPostResponse['post']> = {
		...unknown, status: 'abandoned', abandonedAt: '2026-12-11T01:00:00Z',
	};
	const props = { runId: 'run-test', origin, journalVersion: 2 };
	const abandonLabel = 'Abandon unresolved post';
	const statusUrl = `${endpoint}/post-status?runId=${props.runId}`;
	const refreshButton = () => screen.getByRole('button', { name: 'Refresh posting status' });
	const abandonButton = () => screen.getByRole('button', { name: abandonLabel });
	const requests = () => fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET']);

	async function openConfirmation(): Promise<HTMLElement> {
		await fireEvent.click(await screen.findByRole('button', { name: abandonLabel }));
		return screen.findByRole('dialog', { name: abandonLabel });
	}

	it('can read again for an unknown post but cannot resend it', async () => {
		const posted: PullRequestWorkflowPostResponse = { post: {
			status: 'posted', actor: response.postingActor, message: null,
			postedAt: '2026-12-11T00:00:00Z', commentUrl: 'https://github.example.test/example/project/pull/42#comment-1',
		} };
		fetcher.mockResolvedValueOnce(Response.json({ post: unknown })).mockResolvedValueOnce(Response.json(posted));
		render(WorkflowPullRequestPostStatus, props);
		await screen.findByText('Posting outcome unknown; will not resend');
		expect(screen.getAllByRole('button')).toEqual([refreshButton(), abandonButton()]);
		await fireEvent.click(refreshButton());
		const link = await screen.findByRole('link', { name: 'Open GitHub comment' });
		expect(link.getAttribute('href')).toBe(posted.post?.commentUrl);
		expect(requests()).toEqual([[statusUrl, 'GET'], [statusUrl, 'GET']]);
		expect(screen.queryByRole('button', { name: abandonLabel })).toBeNull();
	});

	it('abandons only the displayed claim after confirmation and preserves the receipt evidence', async () => {
		fetcher.mockResolvedValueOnce(Response.json({ post: unknown })).mockResolvedValueOnce(Response.json({ post: abandoned }));
		render(WorkflowPullRequestPostStatus, props);
		let dialog = await openConfirmation();
		expect(dialog.textContent).toContain(`#42 at ${origin.observedHead}`);
		expect(dialog.textContent).toContain('will not delete or resend');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		expect(requests()).toEqual([[statusUrl, 'GET']]);
		dialog = await openConfirmation();
		await fireEvent.click(within(dialog).getByRole('button', { name: abandonLabel }));
		await screen.findByText('Posting abandoned');
		expect(screen.getByText(abandoned.abandonedAt!)).toBeTruthy();
		expect(screen.getByText('Reply lost')).toBeTruthy();
		expect(screen.getByText('GitHub account: test-reviewer (ID actor-a)')).toBeTruthy();
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body))).toEqual({ runId: props.runId, confirm: true });
		expect(requests()).toEqual([[statusUrl, 'GET'], [`${endpoint}/post-abandon`, 'POST']]);
		expect(screen.queryByRole('button', { name: abandonLabel })).toBeNull();
	});

	it('reloads posting status on a conflict and does not replay the abandonment', async () => {
		const posted = { ...unknown, status: 'posted', postedAt: '2026-12-11T01:00:00Z' };
		fetcher.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockResolvedValueOnce(Response.json({ error: 'Already settled' }, { status: 409 }))
			.mockResolvedValueOnce(Response.json({ post: posted }));
		render(WorkflowPullRequestPostStatus, props);
		await fireEvent.click(within(await openConfirmation()).getByRole('button', { name: abandonLabel }));
		await screen.findByText('Posted');
		expect(requests()).toEqual([[statusUrl, 'GET'], [`${endpoint}/post-abandon`, 'POST'], [statusUrl, 'GET']]);
		expect(screen.queryByRole('button', { name: abandonLabel })).toBeNull();
	});

	it('requires a read-only status check after an unconfirmed abandonment', async () => {
		fetcher.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockRejectedValueOnce(new TypeError('Lost reply'))
			.mockResolvedValueOnce(Response.json({ post: abandoned }));
		render(WorkflowPullRequestPostStatus, props);
		await fireEvent.click(within(await openConfirmation()).getByRole('button', { name: abandonLabel }));
		await screen.findByText(/Garcon could not confirm the abandonment/);
		expect(abandonButton()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(2);
		await fireEvent.click(refreshButton());
		await screen.findByText('Posting abandoned');
		expect(requests()).toEqual([[statusUrl, 'GET'], [`${endpoint}/post-abandon`, 'POST'], [statusUrl, 'GET']]);
	});

	it('does not carry an open confirmation to another run or claim', async () => {
		fetcher.mockResolvedValueOnce(Response.json({ post: unknown })).mockResolvedValueOnce(Response.json({ post: unknown }));
		const rendered = render(WorkflowPullRequestPostStatus, props);
		const original = within(await openConfirmation()).getByRole('button', { name: abandonLabel });
		await rendered.rerender({ ...props, runId: 'run-other', origin: { ...origin, claimId: 'claim-other' } });
		await fireEvent.click(original);
		await waitFor(() => expect(screen.queryByRole('dialog', { name: abandonLabel })).toBeNull());
		expect(requests()).toEqual([[statusUrl, 'GET'], [`${endpoint}/post-status?runId=run-other`, 'GET']]);
	});
});
