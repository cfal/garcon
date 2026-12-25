import { describe, expect, it } from 'vitest';
import { emptyChatExecutionControlState } from '$shared/chat-execution-control';
import {
	classifySubmission,
	requiresQueuedSubmission,
	type SubmissionClassificationInput,
} from '../submission-classifier.js';

function input(
	overrides: Partial<SubmissionClassificationInput> = {},
): SubmissionClassificationInput {
	return {
		draft: undefined,
		pinned: false,
		isProcessing: false,
		control: emptyChatExecutionControlState('server-instance-test'),
		...overrides,
	};
}

describe('classifySubmission', () => {
	it.each([
		['draft chat', input({ draft: {
			agentId: 'claude', model: 'opus', permissionMode: 'default', thinkingMode: 'none',
			firstMessage: 'start', agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		} }), 'draft'],
		['pinned queue', input({ pinned: true }), 'queue'],
		['idle chat', input(), 'run'],
		['ordinary active-turn input', input({ isProcessing: true }), 'queue'],
		[
			'queued predecessor',
			input({
				control: {
					...emptyChatExecutionControlState('server-instance-test'),
					queue: {
						...emptyChatExecutionControlState('server-instance-test').queue,
						entries: [
							{
								id: 'entry-1',
								content: 'first',
								kind: 'turn',
								attachments: [],
								revision: 1,
								createdAt: '2026-07-19T00:00:00.000Z',
								updatedAt: '2026-07-19T00:00:00.000Z',
							},
						],
					},
				},
			}),
			'queue',
		],
		[
			'paused queue',
			input({
				control: {
					...emptyChatExecutionControlState('server-instance-test'),
					queue: {
						...emptyChatExecutionControlState('server-instance-test').queue,
						pause: {
							id: 'pause-1',
							kind: 'manual',
							pausedAt: '2026-07-19T00:00:00.000Z',
						},
					},
				},
			}),
			'queue',
		],
		[
			'queued input before direct submission',
			input({
				control: {
					...emptyChatExecutionControlState('server-instance-test'),
					queue: {
						...emptyChatExecutionControlState('server-instance-test').queue,
						entries: [
							{
								id: 'entry-1',
								content: 'first',
								kind: 'turn',
								attachments: [],
								revision: 1,
								createdAt: '2026-07-19T00:00:00.000Z',
								updatedAt: '2026-07-19T00:00:00.000Z',
							},
						],
					},
				},
			}),
			'queue',
		],
	] as const)('routes %s', (_name, classification, expected) => {
		expect(classifySubmission(classification).kind).toBe(expected);
	});
});

describe('requiresQueuedSubmission', () => {
	it.each([
		['processing chat', input({ isProcessing: true }), true],
		[
			'nonempty queue',
			input({
				control: {
					...emptyChatExecutionControlState('server-instance-test'),
					queue: {
						...emptyChatExecutionControlState('server-instance-test').queue,
						entries: [
							{
								id: 'entry-1',
								content: 'first',
								kind: 'turn',
								attachments: [],
								revision: 1,
								createdAt: '2026-07-19T00:00:00.000Z',
								updatedAt: '2026-07-19T00:00:00.000Z',
							},
						],
					},
				},
			}),
			true,
		],
		[
			'paused queue',
			input({
				control: {
					...emptyChatExecutionControlState('server-instance-test'),
					queue: {
						...emptyChatExecutionControlState('server-instance-test').queue,
						pause: {
							id: 'pause-1',
							kind: 'manual',
							pausedAt: '2026-07-19T00:00:00.000Z',
						},
					},
				},
			}),
			true,
		],
		['idle chat', input(), false],
	] as const)('identifies %s', (_name, classification, expected) => {
		expect(requiresQueuedSubmission(classification)).toBe(expected);
	});
});
