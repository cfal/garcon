import { describe, expect, it } from 'vitest';
import type { PullRequestTriggerView } from '$shared/pull-request-trigger';
import type { WorkflowDefinition, WorkflowRun, WorkflowSidebarResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import {
	decodeBundleResponse,
	decodeCaptureResponse,
	decodeDefinition,
	decodeDefinitionResponse,
	decodeDefinitionsResponse,
	decodePreviewResponse,
	decodePullRequestTriggerPreview,
	decodePullRequestTriggerResponse,
	decodePullRequestWorkflowPost,
	decodeRunDetail,
	decodeRunResponse,
	decodeRunsResponse,
	decodeSidebarResponse,
	decodeSimulateResponse,
	decodeValidateResponse,
	decodeWorkflowWorkspaceFixtureResult,
	decodeWorkflowWorkspaceResult,
	WorkflowDecodeError,
} from '../workflow-decoders.js';
import {
	pendingDecision,
	simulateResponse,
	validateResponse,
} from '$lib/workflows/__tests__/workflow-fixtures.js';

describe('workflow boundary decoders', () => {
	it('requires published definitions and does not drop malformed revision or list rows', () => {
		const head = {
			definitionId: 'synthetic-definition', name: 'Synthetic workflow', revision: 2, bundleDigest: 'sha256:head',
		} satisfies WorkflowDefinition;
		const revision = { ...head, revision: 1, bundleDigest: 'sha256:revision' };
		const detail = { definition: head, revisions: [revision], nextCursor: '2' };
		const listing = { definitions: [head], nextCursor: '3' };
		expect(decodeDefinition(head)).toEqual(head);
		expect(decodeDefinitionResponse(detail)).toEqual(detail);
		expect(decodeDefinitionsResponse(listing)).toEqual(listing);
		expect(() => decodeDefinition({ ...head, bundleDigest: undefined })).toThrow('definition.bundleDigest');
		expect(() => decodeDefinitionResponse({ revisions: [revision] })).toThrow('definitionDetail.definition');
		expect(() => decodeDefinitionResponse({ ...detail, revisions: [{ ...revision, revision: '1' }] }))
			.toThrow('definitionDetail.revisions[0].revision');
		expect(() => decodeDefinitionsResponse({})).toThrow('definitions.definitions');
		expect(() => decodeDefinitionsResponse({ definitions: [head, { ...head, definitionId: null }] }))
			.toThrow('definitions.definitions[1].definitionId');
		expect(() => decodeDefinitionsResponse({ ...listing, nextCursor: 3 })).toThrow('definitions.nextCursor');
	});

	it('requires a typed run in a mutation receipt and every page row', () => {
		const run = {
			runId: 'run-synthetic', origin: { kind: 'manual' }, status: 'completed', name: 'Synthetic run',
			published: { definitionId: 'synthetic-definition', revision: 2 }, archived: false,
			bundleDigest: 'sha256:bundle', journalVersion: 4, isDraftTest: false,
			createdAt: '2026-12-11T00:00:00Z', updatedAt: '2026-12-11T00:00:01Z',
		} satisfies WorkflowRun;
		const listing = { runs: [run], nextCursor: '4' };
		expect(decodeRunResponse({ run })).toEqual({ run });
		expect(decodeRunsResponse(listing)).toEqual(listing);
		expect(() => decodeRunResponse({ success: true })).toThrow('runResponse.run');
		expect(() => decodeRunResponse({ run: { ...run, journalVersion: 2 ** 53 } }))
			.toThrow('runResponse.run.journalVersion');
		expect(() => decodeRunResponse({ run: { ...run, published: { definitionId: run.published.definitionId } } }))
			.toThrow('runResponse.run.published.revision');
		expect(() => decodeRunsResponse({})).toThrow('runs.runs');
		expect(() => decodeRunsResponse({ runs: [run, { ...run, origin: undefined }] }))
			.toThrow('runs.runs[1].origin');
		expect(() => decodeRunsResponse({ ...listing, nextCursor: [] })).toThrow('runs.nextCursor');
	});

	it('distinguishes an absent trigger from missing or malformed authority fields', () => {
		const trigger = {
			id: 'synthetic-trigger', generation: 4, enabled: true, baselineEstablished: true,
			pendingClaim: false, remainingFirings: 2,
			config: {
				connectionId: 'synthetic-connection', definitionId: 'synthetic-definition', revision: 2,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'agent-a' },
				budget: { maxLaunches: 1 }, fixedInputs: { topic: 'Synthetic input' },
				eventInputs: { number: 'number' },
				filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: true },
				debounceMinutes: 1, dailyLimit: 2, maxFirings: 3, postToGithub: false,
			},
		} satisfies PullRequestTriggerView;
		expect(decodePullRequestTriggerResponse({ trigger })).toEqual({ trigger });
		expect(decodePullRequestTriggerResponse({ trigger: null })).toEqual({ trigger: null });
		expect(() => decodePullRequestTriggerResponse({})).toThrow('pullRequestTrigger.trigger');
		for (const [patch, path] of [
			[{ generation: 1.5 }, 'generation'],
			[{ enabled: 'true' }, 'enabled'],
			[{ config: { ...trigger.config, eventInputs: { number: 'title' } } }, 'config.eventInputs.number'],
			[{ config: { ...trigger.config, postToGithub: 'false' } }, 'config.postToGithub'],
		] as const) {
			expect(() => decodePullRequestTriggerResponse({ trigger: { ...trigger, ...patch } }))
				.toThrow(`pullRequestTrigger.trigger.${path}`);
		}
	});

	it('round-trips synthetic control, read and schedule evidence only through the fixture decoder', () => {
		const chatId = 'sim:sim/2:branch:sample%2Fkey/1:1';
		const turnId = 'sim-turn:sim/2:branch:sample%2Fkey/1:1';
		const results = [
			{ kind: 'stopAgent', chatId, turnId, outcome: 'interrupt-requested' },
			{ kind: 'resumeAgent', chatId, turnId, uncertain: false },
			{ kind: 'readChat', window: { chatId, transcriptViewId: 'view-synthetic', messages: [], truncated: false } },
			{ kind: 'sendMessage', recipients: [{ chatId, status: 'delivered' }] },
			{ kind: 'schedulePrompt', chatId, outcome: { status: 'scheduled', receipt: {
				schedule_id: '00000000-0000-4000-8000-000000000001', next_run_at: '2029-02-02T09:15:00.000Z', busy: 'skip',
			} } },
		];
		for (const result of results) {
			expect(decodeWorkflowWorkspaceFixtureResult(result)).toEqual(result);
			expect(() => decodeWorkflowWorkspaceResult(result)).toThrow(/\.chatId$/);
		}
		for (const invalid of ['sim:unissued-invalid-shape', 'sim:sim/1:01', 'sim:sim/1:4294967296',
			'sim:sim/1:1\n', `sim:sim/${'a'.repeat(103)}:1`]) {
			expect(() => decodeWorkflowWorkspaceFixtureResult({ ...results[0], chatId: invalid })).toThrow('workspace.result.chatId');
		}
	});

	it('requires a timestamp for a recorded workflow post abandonment', () => {
		const post = { status: 'abandoned', actor: { id: '1001', login: 'synthetic-reviewer' }, commentUrl: null, postedAt: null, message: 'Reply lost' };
		const recorded = { post: { ...post, abandonedAt: '2026-12-11T01:00:00Z' } };
		expect(decodePullRequestWorkflowPost(recorded)).toEqual(recorded);
		expect(() => decodePullRequestWorkflowPost({ post })).toThrow('post.abandonedAt');
		expect(() => decodePullRequestWorkflowPost({ post: { ...post, abandonedAt: 'invalid' } })).toThrow('post.abandonedAt');
	});

	it('preserves one-off schedule receipts and uncertainty without accepting recurring or queued outcomes', () => {
		const id = '00000000-0000-4000-8000-000000000001';
		const call = { kind: 'schedulePrompt', chatId: '1700000000000001' };
		const receipt = { schedule_id: id, next_run_at: '2029-02-02T09:15:00.000Z', busy: 'skip' };
		const scheduled = (value: unknown) => ({ ...call, outcome: { status: 'scheduled', receipt: value } });
		const uncertain = { ...call, outcome: { status: 'uncertain', scheduleId: id } };
		expect(decodeWorkflowWorkspaceResult(scheduled(receipt))).toEqual(scheduled(receipt));
		expect(decodeWorkflowWorkspaceResult(uncertain)).toEqual(uncertain);
		expect(() => decodeWorkflowWorkspaceResult(scheduled({ ...receipt, busy: 'queue' }))).toThrow('receipt.busy');
		expect(() => decodeWorkflowWorkspaceResult(scheduled({ ...receipt, next_run_at: '2029-02-02T09:15:01.000Z' }))).toThrow('receipt.next_run_at');
		expect(() => decodeWorkflowWorkspaceResult(scheduled({ ...receipt, interval_minutes: 5 }))).toThrow('outcome.receipt');
		expect(() => decodeWorkflowWorkspaceResult({ ...call, outcome: { status: 'uncertain' } })).toThrow('outcome.scheduleId');
	});

	it('decodes native ticket projections and rejects malformed ticket results at their workflow path', () => {
		const version = { storeId: '11111111-1111-4111-8111-111111111111', collectionRevision: 3 };
		const list = { kind: 'ticketRead', reply: { kind: 'list', data: { ...version, items: [], nextBeforeNumber: null } } };
		const history = { kind: 'ticketRead', reply: { kind: 'history', data: { ...version, items: [], nextBeforeSequence: null } } };
		const write = { kind: 'ticketWrite', receipt: { ...version, ticketId: 'G-2', revision: 3, status: 'open' } };
		for (const result of [list, history, write]) expect(decodeWorkflowWorkspaceResult(result)).toEqual(result);
		expect(() => decodeWorkflowWorkspaceResult({ kind: 'ticketRead', reply: { kind: 'read', data: version } })).toThrow('workspace.result.reply.data');
		expect(() => decodeWorkflowWorkspaceResult({ ...write, receipt: { ...write.receipt, status: 'invented' } })).toThrow('workspace.result.receipt');
	});

	it('preserves resume and Stop uncertainty / exact turn evidence', () => {
		const resume = { kind: 'resumeAgent', chatId: '1700000000000001', uncertain: true };
		const stop = { kind: 'stopAgent', chatId: resume.chatId, turnId: 'turn-a', outcome: 'interrupt-requested' };
		expect(decodeWorkflowWorkspaceResult(resume)).toEqual(resume);
		expect(decodeWorkflowWorkspaceResult(stop)).toEqual(stop);
		expect(() => decodeWorkflowWorkspaceResult({ ...stop, outcome: 'stopped' })).toThrow('workspace.result.outcome');
	});

	it('keeps a posting actor in the exact preview and keeps unknown status separate', () => {
		const actor = { id: '1001', login: 'synthetic-reviewer' };
		const preview = {
			previewDigest: 'sha256:plan', bundleDigest: 'sha256:bundle', inputsDigest: 'sha256:inputs',
			semanticsVersion: 'garcon-workflows/3 monty-1.7.0', actions: [], requiresBypassConfirmation: false,
			budget: { maxLaunches: 1 }, diagnostics: [],
		};
		const pull = { number: 42, observedHead: 'a'.repeat(40), exclusion: null };
		const approval = { configDigest: 'sha256:config', preview, postingActor: actor, pulls: [pull] };
		expect(decodePullRequestTriggerPreview(approval)).toEqual(approval);
		expect(() => decodePullRequestTriggerPreview({ ...approval, postingActor: { login: actor.login } })).toThrow('postingActor.id');
		expect(() => decodePullRequestTriggerPreview({ ...approval, pulls: [{ ...pull, exclusion: 'approved' }] }))
			.toThrow('pullRequestTriggerPreview.pulls[0].exclusion');
		expect(() => decodePullRequestTriggerPreview({ ...approval, pulls: [{ ...pull, number: '42' }] }))
			.toThrow('pullRequestTriggerPreview.pulls[0].number');
		const post = { actor, status: 'unknown', commentUrl: null, postedAt: null, message: 'No acknowledgement' };
		expect(decodePullRequestWorkflowPost({ post })).toEqual({ post });
	});
	it('accepts typed synthetic read and search results without accessing a transcript', () => {
		const window = {
			chatId: '1700000000000001', transcriptViewId: 'view-synthetic', truncated: false,
			messages: [{ ordinal: 4, message: { type: 'assistant-message', content: 'Synthetic example', timestamp: '2027-01-01T12:00:00Z' } }],
		};
		expect(decodeWorkflowWorkspaceResult({ kind: 'readChat', window })).toEqual({ kind: 'readChat', window });
		expect(() => decodeWorkflowWorkspaceResult({ kind: 'readChat', window: { ...window, messages: [{ ordinal: 4, message: {} }] } }))
			.toThrow('window.messages[0].message');
		const page = {
			query: 'synthetic', mode: 'page', snippetLimit: 1, results: [], removedStaleResultCount: 0,
			page: { offset: 0, limit: 5, total: 0, hasMore: false, nextOffset: null },
			index: {
				indexedChatCount: 0, pendingChatCount: 0, failedChatCount: 0, unindexedChatCount: 0,
				unsupportedChatCount: 0, resultsTruncated: false, failedChats: [], failedChatsOmittedCount: 0,
			},
		};
		expect(decodeWorkflowWorkspaceResult({ kind: 'searchTranscripts', page })).toEqual({ kind: 'searchTranscripts', page });
	});

	it('preserves ordered message receipts including definite and unknown outcomes', () => {
		const result = { kind: 'sendMessage', recipients: [
			{ chatId: '1700000000000001', status: 'queued' },
			{ chatId: '1700000000000002', status: 'unknown', reason: 'Synthetic reply lost' },
		] };
		expect(decodeWorkflowWorkspaceResult(result)).toEqual(result);
		expect(() => decodeWorkflowWorkspaceResult({ ...result, recipients: [{ chatId: '1700000000000001', status: 'yes' }] }))
			.toThrow('workspace.result.recipients[0].status');
	});
	it('decodes timer, workspace and agent admission operations with their observation selectors', () => {
		const response = simulateResponse();
		const trace = [
			{ ...response.trace[0], id: 'timer', kind: 'timer', data: { dueAtMs: 1_800_000_000_000 } },
			{ ...response.trace[0], id: 'workspace', kind: 'workspace', data: { kind: 'listChats', limit: 1 } },
			{ ...response.trace[0], id: 'admission', kind: 'start-agent', data: {} },
		];
		const pending = [
			{ ...pendingDecision('timer', 1), kind: 'timer', choices: [], accepts: ['timer-fired'] },
			{ ...pendingDecision('workspace', 1), kind: 'workspace', choices: [], accepts: ['workspace'] },
			{ ...pendingDecision('admission', 1), kind: 'start-agent', choices: [], accepts: ['agent-started'] },
		];
		const decoded = decodeSimulateResponse({ ...response, trace, pending });
		expect(decoded.trace).toEqual(trace);
		expect(decoded.pending).toEqual(pending);
	});

	it('preserves pinned semantics in bundle and capture responses without defaulting legacy bundles', () => {
		const legacy = { entry: 'main.py', files: { 'main.py': 'return {}' } };
		const pinned = { ...legacy, semanticsVersion: 'garcon-workflows/3 monty-1.7.0' };
		const response = { bundleDigest: 'sha256:synthetic', bundle: legacy };
		expect(() => decodeBundleResponse(response)).toThrow('bundle.bundle.semanticsVersion');
		expect(decodeBundleResponse({ ...response, bundle: pinned }).bundle).toStrictEqual(pinned);
		const capture = { ...response, executorId: 'local', rootPath: '/p', files: [], bundle: pinned };
		expect(decodeCaptureResponse(capture).bundle).toStrictEqual(pinned);
		expect(() => decodeBundleResponse({ ...response, bundle: { ...pinned, semanticsVersion: 'unknown' } }))
			.toThrow('bundle.bundle.semanticsVersion');
	});

	it('round-trips simulation and validation payloads', () => {
		const simulation = simulateResponse({
			status: 'awaiting-fixture',
			pending: [pendingDecision('op-review-3', 3)],
			unusedFixtures: [{ index: 4, reason: 'Synthetic reason' }],
			truncated: true,
		});
		expect(decodeSimulateResponse(JSON.parse(JSON.stringify(simulation)))).toEqual(simulation);
		const validation = validateResponse({
			diagnostics: [
				{
					severity: 'warning',
					code: 'synthetic',
					message: 'Synthetic warning',
					source: {
						bundleDigest: 'sha256:synthetic',
						relativeFile: 'workflow.py',
						line: 3,
						range: { start: 4, end: 9 },
					},
				},
			],
		});
		expect(decodeValidateResponse(JSON.parse(JSON.stringify(validation)))).toEqual(validation);
	});

	it('rejects a simulation response that is not marked as a simulation', () => {
		const response = { ...simulateResponse(), kind: 'live' };
		expect(() => decodeSimulateResponse(response)).toThrow(WorkflowDecodeError);
	});

	it('rejects unknown statuses, causes and observation kinds', () => {
		expect(() => decodeSimulateResponse({ ...simulateResponse(), status: 'approved' })).toThrow(
			WorkflowDecodeError,
		);
		const trace = simulateResponse().trace;
		expect(() =>
			decodeSimulateResponse({
				...simulateResponse(),
				trace: [{ ...trace[0], causes: [{ kind: 'guess' }] }],
			}),
		).toThrow(WorkflowDecodeError);
		expect(() =>
			decodeSimulateResponse({
				...simulateResponse(),
				pending: [{ ...pendingDecision('op', 1), accepts: ['approval'] }],
			}),
		).toThrow(WorkflowDecodeError);
	});

	it('decodes live run detail with budget and confirmed chat links', () => {
		const detail = {
			run: {
				runId: 'run-synthetic',
				name: 'Synthetic run',
				status: 'awaiting-decision',
				origin: { kind: 'manual' },
				archived: false,
				bundleDigest: 'sha256:synthetic',
				journalVersion: 7,
				isDraftTest: true,
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:01Z',
			},
			inputs: { topic: 'Synthetic' },
			budget: { launchesUsed: 2, maxLaunches: 5 },
			outstanding: { claimedAttempts: 1, unknownAttempts: 0, canArchive: false, canAbandon: false },
			trace: [
				{
					...simulateResponse().trace[0],
					attempts: [{ number: 1, status: 'completed', chatId: '1700000000000001' }],
				},
			],
			pending: [pendingDecision('op-review-1', 1)],
		};
		expect(decodeRunDetail(detail)).toEqual(detail);
		expect(() => decodeRunDetail({ ...detail, trace: [{
			...detail.trace[0], attempts: [{ number: 1, status: 'completed', chatId: 'sim:sim/1:1' }],
		}] })).toThrow('runDetail.trace[0].attempts[0].chatId');
		const pullRequest = {
			kind: 'pullRequest', triggerId: 'trigger-a', claimId: 'claim-a', repoId: 'repo-a',
			prNumber: 2, observedHead: 'a'.repeat(40),
		} as const;
		for (const origin of [
			{ kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-12T09:00:00.000Z' },
			pullRequest,
			{ ...pullRequest, prNumber: 0 },
			{ ...pullRequest, prNumber: 0xffff_ffff },
		]) {
			expect(decodeRunDetail({ ...detail, run: { ...detail.run, origin } }).run.origin).toEqual(origin);
		}
		for (const origin of [
			undefined,
			{ kind: 'unknown' },
			{ kind: 'schedule' },
			{ kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-12T09:00:00.000Z', triggerId: 'trigger-a' },
			{ kind: 'manual', scheduleId: 'schedule-a' },
			{ kind: 'manual', extra: true },
			{ kind: 'pullRequest', prNumber: '2' },
			{ ...pullRequest, prNumber: '2' },
			{ ...pullRequest, prNumber: -1 },
			{ ...pullRequest, prNumber: 1.5 },
			{ ...pullRequest, prNumber: 0x1_0000_0000 },
			{ ...pullRequest, scheduleId: 'schedule-a' },
			{ ...pullRequest, extra: true },
		]) {
			expect(() => decodeRunDetail({ ...detail, run: { ...detail.run, origin } })).toThrow(WorkflowDecodeError);
		}
		expect(() => decodeRunDetail({ ...detail, budget: undefined })).toThrow(WorkflowDecodeError);
		expect(() => decodeRunDetail({ ...detail, outstanding: undefined })).toThrow(WorkflowDecodeError);
		for (const outstanding of [
			{ ...detail.outstanding, claimedAttempts: -0.5 },
			{ ...detail.outstanding, canArchive: 'true' },
			{ claimedAttempts: 0, unknownAttempts: 0, canArchive: false },
		]) {
			expect(() => decodeRunDetail({ ...detail, outstanding })).toThrow(WorkflowDecodeError);
		}
	});

	it('decodes operator explanations on run detail and attempts', () => {
		const explained = {
			run: {
				runId: 'run-synthetic',
				name: 'Synthetic run',
				status: 'needs-attention',
				origin: { kind: 'manual' },
				archived: false,
				bundleDigest: 'sha256:synthetic',
				journalVersion: 1,
				isDraftTest: false,
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:00Z',
			},
			diagnostic: { severity: 'error', code: 'SYNTHETIC', message: 'Synthetic explanation' },
			inputs: {},
			budget: { launchesUsed: 0, maxLaunches: 1 },
			outstanding: { claimedAttempts: 0, unknownAttempts: 1, canArchive: false, canAbandon: true },
			trace: [
				{
					...simulateResponse().trace[0],
					status: 'unknown',
					attempts: [
						{ number: 1, status: 'unknown', reason: 'Synthetic attempt reason', outstandingUnknown: false },
						{ number: 2, status: 'unknown', outstandingUnknown: true },
						{ number: 3, status: 'unknown' },
					],
				},
			],
			pending: [],
		};
		expect(decodeRunDetail(explained)).toEqual(explained);
		expect(() =>
			decodeRunDetail({ ...explained, diagnostic: { severity: 'fatal', code: 'X', message: 'Y' } }),
		).toThrow(WorkflowDecodeError);
		expect(() =>
			decodeRunDetail({
				...explained,
				trace: [{ ...explained.trace[0], attempts: [{ number: 1, status: 'unknown', reason: 4 }] }],
			}),
		).toThrow(WorkflowDecodeError);
		for (const outstandingUnknown of ['true', null]) {
			const operation = explained.trace[0];
			expect(() => decodeRunDetail({
				...explained,
				trace: [{ ...operation, attempts: [{ ...operation.attempts[0], outstandingUnknown }] }],
			})).toThrow('runDetail.trace[0].attempts[0].outstandingUnknown');
		}
	});

	it('decodes operator additions only as declared action and open signal names', () => {
		const detail = {
			run: {
				runId: 'run-synthetic',
				name: 'Synthetic run',
				status: 'running',
				origin: { kind: 'manual' },
				archived: false,
				bundleDigest: 'sha256:synthetic',
				journalVersion: 4,
				isDraftTest: false,
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:00Z',
			},
			inputs: {},
			budget: { launchesUsed: 1, maxLaunches: 3 },
			outstanding: { claimedAttempts: 0, unknownAttempts: 0, canArchive: false, canAbandon: false },
			trace: [],
			pending: [],
			additions: {
				actionIds: ['write', 'check'],
				openSignals: { 'run/run-synthetic/0': ['finding', 'question'] },
			},
		};
		expect(decodeRunDetail(detail)).toEqual(detail);
		const { additions: _omitted, ...without } = detail;
		expect(decodeRunDetail(without)).toEqual(without);
		const truncated = { ...detail, pendingTruncated: true as const };
		expect(decodeRunDetail(truncated)).toEqual(truncated);
		for (const pendingTruncated of [false, 'true', 1]) {
			expect(() => decodeRunDetail({ ...detail, pendingTruncated })).toThrow(WorkflowDecodeError);
		}
		expect(() =>
			decodeRunDetail({
				...detail,
				additions: { actionIds: [], openSignals: { 'run/run-synthetic/0': 'finding' } },
			}),
		).toThrow('Invalid workflow response at runDetail.additions.openSignals.run/run-synthetic/0');
		for (const additions of [
			{ actionIds: ['write', 3], openSignals: {} },
			{ actionIds: [], openSignals: { 'run/run-synthetic/0': 'finding' } },
			{ actionIds: [], openSignals: [] },
			{ openSignals: {} },
		]) {
			expect(() => decodeRunDetail({ ...detail, additions })).toThrow(WorkflowDecodeError);
		}
	});

	it('decodes action settings modes only from the shared contract values', () => {
		const response = validateResponse();
		const program = response.program!;
		const withSettings = (settings: Record<string, unknown>) => ({
			...response,
			program: { ...program, actions: [{ ...program.actions[0], settings }, ...program.actions.slice(1)] },
		});
		const valid = withSettings({ permissionMode: 'manualBypass', thinkingMode: 'xhigh', model: 'synthetic' });
		expect(decodeValidateResponse(valid)).toEqual(valid);
		expect(() => decodeValidateResponse(withSettings({ permissionMode: 'yolo' }))).toThrow(
			'Invalid workflow response at validate.program.actions[0].settings.permissionMode',
		);
		expect(() => decodeValidateResponse(withSettings({ thinkingMode: 'think' }))).toThrow(
			'Invalid workflow response at validate.program.actions[0].settings.thinkingMode',
		);
		const preview = {
			previewDigest: 'sha256:preview',
			bundleDigest: 'sha256:bundle',
			inputsDigest: 'sha256:inputs',
			semanticsVersion: 'garcon-workflows/3 monty-1.7.0',
			actions: [
				{ actionId: 'write', kind: 'agent', inherited: [], maxActivations: 1, permissionMode: 'bypassPermissions' },
			],
			requiresBypassConfirmation: true,
			budget: { maxLaunches: 1 },
			diagnostics: [],
		};
		expect(decodePreviewResponse(preview)).toEqual(preview);
		for (const semanticsVersion of [undefined, 'unknown', null]) {
			expect(() => decodePreviewResponse({ ...preview, semanticsVersion })).toThrow('preview.semanticsVersion');
		}
		expect(() =>
			decodePreviewResponse({ ...preview, actions: [{ ...preview.actions[0], permissionMode: 'everything' }] }),
		).toThrow('Invalid workflow response at preview.actions[0].permissionMode');
	});

	it('preserves real declaration references and typed Python preview settings', () => {
		const response = validateResponse();
		const program = response.program!;
		const ref = { bundleDigest: response.bundleDigest, relativeFile: 'workflow.py', line: 11 };
		const scriptPermissions = { mode: 'custom', rules: { read_chat: 'deny' } };
		const action = { ...program.actions[0], settings: { scriptPermissions }, source: ref };
		expect(decodeValidateResponse({ ...response, program: { ...program, actions: [action] } }).program?.actions)
			.toEqual([action]);
		const preview = {
			previewDigest: 'sha256:preview', bundleDigest: response.bundleDigest, inputsDigest: 'sha256:inputs',
			semanticsVersion: 'garcon-workflows/3 monty-1.7.0', requiresBypassConfirmation: false,
			budget: { maxLaunches: 1 }, diagnostics: [],
			actions: [{ actionId: 'write', kind: 'agent', inherited: [], maxActivations: 1, scriptPermissions, nativePointFork: false }],
		};
		expect(decodePreviewResponse(preview)).toEqual(preview);
		expect(() => decodePreviewResponse({ ...preview, actions: [{ ...preview.actions[0], nativePointFork: 'false' }] }))
			.toThrow('preview.actions[0].nativePointFork');
	});

	it('decodes sidebar snapshots with curated fields and optional draft definition IDs', () => {
		const run = {
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'running',
			origin: { kind: 'manual' },
			definitionId: 'synthetic-definition',
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 7,
			attention: { running: 1, awaitingDecision: 2, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: true,
			links: [
				{ operationId: 'run/run-synthetic/0', attempt: 1, chatId: '1700000000000001', attemptCount: 2 },
				{ operationId: 'run/run-synthetic/1', attempt: 2, chatId: '1700000000000002', attemptCount: 1 },
			],
			linksTruncated: false,
		} satisfies WorkflowSidebarRun;
		const snapshot = {
			revision: 12,
			runs: [
				run,
				{
					runId: 'run-scheduled',
					name: 'Scheduled run',
					status: 'completed',
					origin: { kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2026-12-10T09:00:00.000Z' },
					updatedAt: '2026-12-10T09:00:00.000Z',
					journalVersion: 3,
					attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
					hasUnresolvedAttempts: false,
					links: [],
					linksTruncated: false,
				},
				{
					runId: 'run-pull',
					name: 'Pull request run',
					status: 'failed',
					origin: {
						kind: 'pullRequest',
						triggerId: 'trigger-a',
						claimId: 'claim-a',
						repoId: 'repo-a',
						prNumber: 42,
						observedHead: 'a'.repeat(40),
					},
					updatedAt: '2026-12-09T09:00:00.000Z',
					journalVersion: 0,
					attention: { running: 0, awaitingDecision: 0, failed: 1, unknown: 0, budgetLimited: 0 },
					hasUnresolvedAttempts: true,
					links: [],
					linksTruncated: true,
				},
			],
			hasMoreTerminal: true,
		} satisfies WorkflowSidebarResponse;
		const decoded = decodeSidebarResponse(JSON.parse(JSON.stringify(snapshot)));
		expect(decoded).toEqual(snapshot);
		expect(Object.hasOwn(decoded.runs[1]!, 'definitionId')).toBe(false);
		expect(Object.keys(decoded)).toEqual(['revision', 'runs', 'hasMoreTerminal']);
		expect(Object.keys(decoded.runs[0]!).sort()).toEqual([
			'attention',
			'definitionId',
			'hasUnresolvedAttempts',
			'journalVersion',
			'links',
			'linksTruncated',
			'name',
			'origin',
			'runId',
			'status',
			'updatedAt',
		]);
		expect(Object.keys(decoded.runs[0]!.attention).sort()).toEqual([
			'awaitingDecision',
			'budgetLimited',
			'failed',
			'running',
			'unknown',
		]);
		expect(Object.keys(decoded.runs[0]!.links[0]!).sort()).toEqual([
			'attempt',
			'attemptCount',
			'chatId',
			'operationId',
		]);
	});

	it('rejects malformed sidebar revisions, counts, booleans, statuses and timestamps', () => {
		const run = {
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'running',
			origin: { kind: 'manual' },
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 7,
			attention: { running: 1, awaitingDecision: 2, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: true,
			links: [
				{ operationId: 'run/run-synthetic/0', attempt: 1, chatId: '1700000000000001', attemptCount: 2 },
			],
			linksTruncated: false,
		} satisfies WorkflowSidebarRun;
		const snapshot = { revision: 12, runs: [run], hasMoreTerminal: false } satisfies WorkflowSidebarResponse;
		for (const revision of [-1, 1.5, 2 ** 53, '12', null, undefined]) {
			expect(() => decodeSidebarResponse({ ...snapshot, revision })).toThrow('sidebar.revision');
		}
		for (const journalVersion of [-1, 1.5, 2 ** 53, '7', null, undefined]) {
			expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, journalVersion }] }))
				.toThrow('sidebar.runs[0].journalVersion');
		}
		for (const key of ['running', 'awaitingDecision', 'failed', 'unknown', 'budgetLimited'] as const) {
			for (const value of [-1, 1.5, 0x1_0000_0000, 2 ** 53, '0', null, undefined]) {
				expect(() => decodeSidebarResponse({
					...snapshot,
					runs: [{ ...run, attention: { ...run.attention, [key]: value } }],
				})).toThrow(`sidebar.runs[0].attention.${key}`);
			}
		}
		for (const hasUnresolvedAttempts of [undefined, null, 'false', 0]) {
			expect(() => decodeSidebarResponse({
				...snapshot,
				runs: [{ ...run, links: [], hasUnresolvedAttempts }],
			})).toThrow('sidebar.runs[0].hasUnresolvedAttempts');
		}
		for (const linksTruncated of [undefined, null, 'false', 0]) {
			expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, linksTruncated }] }))
				.toThrow('sidebar.runs[0].linksTruncated');
		}
		for (const hasMoreTerminal of [undefined, null, 'true', 1]) {
			expect(() => decodeSidebarResponse({ ...snapshot, hasMoreTerminal }))
				.toThrow('sidebar.hasMoreTerminal');
		}
		for (const status of ['blocked', 'needs_attention', 'running ', undefined, null]) {
			expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, status }] }))
				.toThrow('sidebar.runs[0].status');
		}
		const pullRequest = {
			kind: 'pullRequest', triggerId: 'trigger-a', claimId: 'claim-a', repoId: 'repo-a',
			prNumber: 42, observedHead: 'a'.repeat(40),
		} as const;
		for (const [origin, path] of [
			[undefined, 'sidebar.runs[0].origin'],
			[null, 'sidebar.runs[0].origin'],
			[{ kind: 'unknown' }, 'sidebar.runs[0].origin.kind'],
			[{ kind: 'schedule' }, 'sidebar.runs[0].origin.scheduleId'],
			[{ kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2026-12-10T09:00:00.000Z', triggerId: 'trigger-a' }, 'sidebar.runs[0].origin.triggerId'],
			[{ kind: 'manual', scheduleId: 'schedule-a' }, 'sidebar.runs[0].origin.scheduleId'],
			[{ kind: 'manual', extra: true }, 'sidebar.runs[0].origin.extra'],
			[{ kind: 'pullRequest', prNumber: '2' }, 'sidebar.runs[0].origin.triggerId'],
			[{ ...pullRequest, prNumber: '2' }, 'sidebar.runs[0].origin.prNumber'],
			[{ ...pullRequest, prNumber: -1 }, 'sidebar.runs[0].origin.prNumber'],
			[{ ...pullRequest, prNumber: 1.5 }, 'sidebar.runs[0].origin.prNumber'],
			[{ ...pullRequest, prNumber: 0x1_0000_0000 }, 'sidebar.runs[0].origin.prNumber'],
			[{ ...pullRequest, scheduleId: 'schedule-a' }, 'sidebar.runs[0].origin.scheduleId'],
			[{ ...pullRequest, extra: true }, 'sidebar.runs[0].origin.extra'],
		] as const) {
			expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, origin }] }))
				.toThrow(path);
		}
		for (const updatedAt of [
			'2026-12-11T00:00:00Z',
			'2026-12-11T00:00:00.000+00:00',
			'2026-13-11T00:00:00.000Z',
			'not-a-date',
			'',
			null,
			undefined,
		]) {
			expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, updatedAt }] }))
				.toThrow('sidebar.runs[0].updatedAt');
		}
	});

	it('validates sidebar link tuples, duplicates and link caps', () => {
		const run = {
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'running',
			origin: { kind: 'manual' },
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 7,
			attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: false,
			links: [
				{ operationId: 'run/run-synthetic/0', attempt: 1, chatId: '1700000000000001', attemptCount: 2 },
			],
			linksTruncated: false,
		} satisfies WorkflowSidebarRun;
		const snapshot = { revision: 12, runs: [run], hasMoreTerminal: false } satisfies WorkflowSidebarResponse;
		const link = run.links[0]!;
		for (const attempt of [0, -1, 1.5, 0x1_0000_0000, '1', 2 ** 53, null, undefined]) {
			expect(() => decodeSidebarResponse({
				...snapshot,
				runs: [{ ...run, links: [{ ...link, attempt }] }],
			})).toThrow('sidebar.runs[0].links[0].attempt');
		}
		for (const attemptCount of [0, -1, 1.5, 0x1_0000_0000, '1', 2 ** 53, null, undefined]) {
			expect(() => decodeSidebarResponse({
				...snapshot,
				runs: [{ ...run, links: [{ ...link, attemptCount }] }],
			})).toThrow('sidebar.runs[0].links[0].attemptCount');
		}
		for (const chatId of [
			'sim:sim/1:1',
			'0000000000000000',
			'170000000000000a',
			'123',
			1700000000000001,
			null,
			undefined,
		]) {
			expect(() => decodeSidebarResponse({
				...snapshot,
				runs: [{ ...run, links: [{ ...link, chatId }] }],
			})).toThrow('sidebar.runs[0].links[0].chatId');
		}
		for (const operationId of [null, undefined, 3]) {
			expect(() => decodeSidebarResponse({
				...snapshot,
				runs: [{ ...run, links: [{ ...link, operationId }] }],
			})).toThrow('sidebar.runs[0].links[0].operationId');
		}
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [{ ...run, links: [{ ...link, extra: true }] }],
		})).toThrow('sidebar.runs[0].links[0].extra');
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [{ ...run, links: [{ ...link }, { ...link, operationId: 'run/run-synthetic/1' }] }],
		})).toThrow('sidebar.runs[0].links[1].chatId');
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [{
				...run,
				links: [{ ...link }, { ...link, chatId: '1700000000000002' }],
			}],
		})).toThrow('sidebar.runs[0].links[1].attempt');
		const sameOperation = {
			...run,
			links: [{ ...link }, { ...link, attempt: 2, chatId: '1700000000000002' }],
		};
		expect(decodeSidebarResponse({ ...snapshot, runs: [sameOperation] }).runs[0]!.links)
			.toEqual(sameOperation.links);
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [run, { ...run, links: [], linksTruncated: false }],
		})).toThrow('sidebar.runs[1].runId');
		const crossRun = { ...run, runId: 'run-other' };
		expect(decodeSidebarResponse({ ...snapshot, runs: [run, crossRun] }).runs).toHaveLength(2);
		const links32 = Array.from({ length: 32 }, (_, index) => ({
			operationId: `run/run-synthetic/${index}`,
			attempt: 1,
			chatId: String(1_700_000_000_000_000 + index),
			attemptCount: 1,
		}));
		expect(decodeSidebarResponse({
			...snapshot,
			runs: [{ ...run, links: links32, linksTruncated: true }],
		}).runs[0]!.links).toHaveLength(32);
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [{
				...run,
				links: [
					...links32,
					{ operationId: 'run/run-synthetic/32', attempt: 1, chatId: String(1_700_000_000_000_032), attemptCount: 1 },
				],
			}],
		})).toThrow('sidebar.runs[0].links');
		const runs1024 = Array.from({ length: 32 }, (_, runIndex) => ({
			...run,
			runId: `run-cap-${runIndex}`,
			links: links32.map((entry, linkIndex) => ({
				...entry,
				operationId: `run/run-cap-${runIndex}/${linkIndex}`,
			})),
		}));
		expect(decodeSidebarResponse({ ...snapshot, runs: runs1024 }).runs
			.reduce((total, entry) => total + entry.links.length, 0)).toBe(1024);
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [
				...runs1024,
				{
					...run,
					runId: 'run-extra',
					links: [{ operationId: 'run/run-extra/0', attempt: 1, chatId: '1700000000000001', attemptCount: 1 }],
				},
			],
		})).toThrow('sidebar.runs[32].links');
	});

	it('rejects sidebar payloads with extra or forbidden fields', () => {
		const run = {
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'running',
			origin: { kind: 'manual' },
			definitionId: 'synthetic-definition',
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 7,
			attention: { running: 1, awaitingDecision: 2, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: true,
			links: [
				{ operationId: 'run/run-synthetic/0', attempt: 1, chatId: '1700000000000001', attemptCount: 2 },
			],
			linksTruncated: false,
		} satisfies WorkflowSidebarRun;
		const snapshot = { revision: 12, runs: [run], hasMoreTerminal: false } satisfies WorkflowSidebarResponse;
		for (const extra of [
			{ archived: false },
			{ bundle: { entry: 'main.py', files: {} } },
			{ inputs: {} },
			{ createdAt: '2026-12-11T00:00:00.000Z' },
		]) {
			expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, ...extra }] }))
				.toThrow(/^Invalid workflow response at sidebar\.runs\[0\]\./);
		}
		expect(() => decodeSidebarResponse({ ...snapshot, extra: true })).toThrow('sidebar.extra');
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [{ ...run, attention: { ...run.attention, total: 0 } }],
		})).toThrow('sidebar.runs[0].attention.total');
		expect(() => decodeSidebarResponse({
			...snapshot,
			runs: [{ ...run, links: [{ ...run.links[0], sequence: 1 }] }],
		})).toThrow('sidebar.runs[0].links[0].sequence');
		expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, definitionId: null }] }))
			.toThrow('sidebar.runs[0].definitionId');
		expect(() => decodeSidebarResponse({ ...snapshot, runs: {} })).toThrow('sidebar.runs');
		expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, attention: undefined }] }))
			.toThrow('sidebar.runs[0].attention');
		expect(() => decodeSidebarResponse({ ...snapshot, runs: [{ ...run, links: undefined }] }))
			.toThrow('sidebar.runs[0].links');
		expect(() => decodeSidebarResponse(null)).toThrow('sidebar');
	});

	it('accepts sidebar u32 maximums and pull request origin range edges', () => {
		const run = {
			runId: 'run-u32',
			name: 'Synthetic run',
			status: 'completed',
			origin: {
				kind: 'pullRequest',
				triggerId: 'trigger-a',
				claimId: 'claim-a',
				repoId: 'repo-a',
				prNumber: 0xffff_ffff,
				observedHead: 'a'.repeat(40),
			},
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 0x1f_ffff_ffff_ffff,
			attention: { running: 0xffff_ffff, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: false,
			links: [
				{ operationId: 'run/run-u32/0', attempt: 0xffff_ffff, chatId: '1700000000000001', attemptCount: 0xffff_ffff },
			],
			linksTruncated: false,
		} satisfies WorkflowSidebarRun;
		const snapshot = { revision: 0x1f_ffff_ffff_ffff, runs: [run], hasMoreTerminal: false } satisfies WorkflowSidebarResponse;
		expect(decodeSidebarResponse(JSON.parse(JSON.stringify(snapshot)))).toEqual(snapshot);
		for (const prNumber of [0, 0xffff_ffff]) {
			const origin = { ...run.origin, prNumber };
			expect(decodeSidebarResponse({ ...snapshot, runs: [{ ...run, origin }] }).runs[0]!.origin)
				.toEqual(origin);
		}
	});
});
