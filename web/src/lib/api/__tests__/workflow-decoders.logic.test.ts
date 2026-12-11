import { describe, expect, it } from 'vitest';
import {
	decodeRunDetail,
	decodeSimulateResponse,
	decodeValidateResponse,
	WorkflowDecodeError,
} from '../workflow-decoders.js';
import {
	pendingDecision,
	simulateResponse,
	validateResponse,
} from '$lib/workflows/__tests__/workflow-fixtures.js';

describe('workflow boundary decoders', () => {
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
						relativeFile: 'workflow.lua',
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
				archived: false,
				bundleDigest: 'sha256:synthetic',
				journalVersion: 7,
				isDraftTest: true,
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:01Z',
			},
			inputs: { topic: 'Synthetic' },
			budget: { launchesUsed: 2, maxLaunches: 5 },
			trace: [
				{
					...simulateResponse().trace[0],
					attempts: [{ number: 1, status: 'completed', chatId: 'chat-synthetic' }],
				},
			],
			pending: [pendingDecision('op-review-1', 1)],
		};
		expect(decodeRunDetail(detail)).toEqual(detail);
		expect(() => decodeRunDetail({ ...detail, budget: undefined })).toThrow(WorkflowDecodeError);
	});
});
