import { describe, expect, it, vi } from 'vitest';
import type { AcceptedInputTransport } from '../accepted-input-submission-service.js';
import { AcceptedInputSubmissionService } from '../accepted-input-submission-service.js';
import {
	pendingScriptPolicyAndSettings,
	trackScriptPolicyWrite,
} from '../script-policy-write-barrier.js';

function transport(overrides: Partial<AcceptedInputTransport> = {}): AcceptedInputTransport {
	return {
		start: vi.fn(),
		run: vi.fn(),
		fork: vi.fn(),
		selfHandoff: vi.fn(),
		enqueue: vi.fn(),
		steer: vi.fn(),
		steerQueuedEntry: vi.fn(),
		...overrides,
	};
}

describe('AcceptedInputSubmissionService', () => {
	it('materializes a draft request once after startup state is installed', async () => {
		let agentSettings = {
			ownerId: 'direct',
			schemaVersion: 1,
			values: { phase: 'before-startup' },
		};
		const start = vi
			.fn()
			.mockRejectedValueOnce(new TypeError('connection closed'))
			.mockResolvedValueOnce({ success: true, status: 'duplicate' });
		const createInput = vi.fn(() => ({
			chatId: 'chat-1',
			agentId: 'direct',
			projectPath: '/project',
			model: 'model-1',
			permissionMode: 'default' as const,
			thinkingMode: 'none' as const,
			agentSettings,
			command: 'hello',
		}));
		const service = new AcceptedInputSubmissionService(
			transport({ start }),
			vi.fn().mockReturnValueOnce('request-1').mockReturnValueOnce('message-1'),
		);

		const submission = service.start(createInput);
		expect(createInput).not.toHaveBeenCalled();
		agentSettings = {
			ownerId: 'direct',
			schemaVersion: 1,
			values: { phase: 'after-startup' },
		};
		await submission.submit();

		expect(createInput).toHaveBeenCalledOnce();
		expect(start).toHaveBeenCalledTimes(2);
		expect(start.mock.calls[0]?.[0]).toBe(start.mock.calls[1]?.[0]);
		expect(start.mock.calls[0]?.[0]).toMatchObject({
			agentSettings: { ownerId: 'direct', values: { phase: 'after-startup' } },
		});
	});

	it('creates direct identities before submission and preserves them across retry', async () => {
		const requests: unknown[] = [];
		const run = vi
			.fn()
			.mockImplementationOnce(async (request) => {
				requests.push(request);
				throw new TypeError('connection closed');
			})
			.mockImplementationOnce(async (request) => {
				requests.push(request);
				return { success: true, status: 'duplicate' };
			});
		const createId = vi.fn().mockReturnValueOnce('request-1').mockReturnValueOnce('message-1');
		const service = new AcceptedInputSubmissionService(transport({ run }), createId);

		const submission = service.run({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			command: 'hello',
			permissionMode: 'default',
			thinkingMode: 'none',
			agentSettings: { ownerId: 'direct', schemaVersion: 1, values: {} },
			model: 'model-1',
		});

		expect(submission.clientRequestId).toBe('request-1');
		expect(submission.clientMessageId).toBe('message-1');
		await expect(submission.submit()).resolves.toMatchObject({ status: 'duplicate' });
		expect(requests).toHaveLength(2);
		expect(requests[0]).toBe(requests[1]);
		expect(requests[0]).toMatchObject({
			clientRequestId: 'request-1',
			clientMessageId: 'message-1',
		});
		expect(createId).toHaveBeenCalledTimes(2);
	});

	it('adds handoff-fork consent without changing the logical command identities', async () => {
		const fork = vi.fn().mockResolvedValue({ success: true, status: 'accepted' });
		const service = new AcceptedInputSubmissionService(
			transport({ fork }),
			vi.fn().mockReturnValueOnce('request-fork').mockReturnValueOnce('message-fork'),
		);
		const submission = service.fork({
			sourceChatId: 'chat-1',
			chatId: 'chat-2',
			command: 'continue',
		});

		await submission.submit();
		await submission.submitWithHandoffFork();

		expect(fork).toHaveBeenCalledTimes(2);
		expect(fork.mock.calls[0]?.[0]).toEqual({
			sourceChatId: 'chat-1',
			chatId: 'chat-2',
			command: 'continue',
			clientRequestId: 'request-fork',
			clientMessageId: 'message-fork',
		});
		expect(fork.mock.calls[1]?.[0]).toEqual({
			...fork.mock.calls[0]?.[0],
			allowHandoffFork: true,
		});
	});

	it('uses stable request and message identities for queued submissions', async () => {
		const enqueue = vi.fn().mockResolvedValue({ success: true, status: 'accepted' });
		const createId = vi.fn()
			.mockReturnValueOnce('queue-request')
			.mockReturnValueOnce('queue-message');
		const service = new AcceptedInputSubmissionService(
			transport({ enqueue }),
			createId,
		);

		const queued = service.enqueue({ chatId: 'chat-1', transcriptViewId: 'view-1', content: 'later' });
		await queued.submit();

		expect(queued).toMatchObject({ clientRequestId: 'queue-request', clientMessageId: 'queue-message' });
		expect(enqueue).toHaveBeenCalledWith({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			content: 'later',
			clientRequestId: 'queue-request',
			clientMessageId: 'queue-message',
		});
	});

	it('creates both steering identities before submission', async () => {
		const steer = vi.fn().mockResolvedValue({ success: true, status: 'accepted' });
		const createId = vi.fn().mockReturnValueOnce('request-1').mockReturnValueOnce('message-1');
		const service = new AcceptedInputSubmissionService(transport({ steer }), createId);

		const submission = service.steer({ chatId: 'chat-1', transcriptViewId: 'view-1', content: 'focus here' });

		expect(submission).toMatchObject({
			clientRequestId: 'request-1',
			clientMessageId: 'message-1',
		});
		await submission.submit();
		expect(steer).toHaveBeenCalledWith({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			content: 'focus here',
			clientRequestId: 'request-1',
			clientMessageId: 'message-1',
		});
	});

	it('retries queued steering with the same request identity and queue observation', async () => {
		const requests: unknown[] = [];
		const steerQueuedEntry = vi
			.fn()
			.mockImplementationOnce(async (request) => {
				requests.push(request);
				throw new TypeError('connection closed');
			})
			.mockImplementationOnce(async (request) => {
				requests.push(request);
				return { success: true, status: 'duplicate' };
			});
		const createId = vi.fn().mockReturnValueOnce('request-1');
		const service = new AcceptedInputSubmissionService(transport({ steerQueuedEntry }), createId);

		const submission = service.steerQueuedEntry({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			entryId: 'entry-1',
			expectedRevision: 3,
			expectedReorderRevision: 7,
		});

		expect(submission).toMatchObject({
			clientRequestId: 'request-1',
		});
		await expect(submission.submit()).resolves.toMatchObject({ status: 'duplicate' });
		expect(requests).toHaveLength(2);
		expect(requests[0]).toBe(requests[1]);
		expect(requests[0]).toEqual({
			chatId: 'chat-1',
			entryId: 'entry-1',
			expectedRevision: 3,
			expectedReorderRevision: 7,
			clientRequestId: 'request-1',
			transcriptViewId: 'view-1',
		});
	});

	it('holds run, queue, steer, and queued steer transport until policy writes succeed', async () => {
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-policy', policyWrite.promise);
		const run = vi.fn().mockResolvedValue({ success: true });
		const enqueue = vi.fn().mockResolvedValue({ success: true });
		const steer = vi.fn().mockResolvedValue({ success: true });
		const steerQueuedEntry = vi.fn().mockResolvedValue({ success: true });
		const service = new AcceptedInputSubmissionService(
			transport({ run, enqueue, steer, steerQueuedEntry }),
		);
		const submissions = [
			service.run({
				chatId: 'chat-policy',
				transcriptViewId: 'view-1',
				command: 'hello',
			}),
			service.enqueue({
				chatId: 'chat-policy',
				transcriptViewId: 'view-1',
				content: 'later',
			}),
			service.steer({
				chatId: 'chat-policy',
				transcriptViewId: 'view-1',
				content: 'focus here',
			}),
			service.steerQueuedEntry({
				chatId: 'chat-policy',
				transcriptViewId: 'view-1',
				entryId: 'entry-1',
				expectedRevision: 3,
				expectedReorderRevision: 7,
			}),
		].map((submission) => submission.submit());
		await Promise.resolve();
		for (const transportCall of [run, enqueue, steer, steerQueuedEntry]) {
			expect(transportCall).not.toHaveBeenCalled();
		}
		policyWrite.resolve();
		await Promise.all(submissions);
		for (const transportCall of [run, enqueue, steer, steerQueuedEntry]) {
			expect(transportCall).toHaveBeenCalledOnce();
		}
	});

	it('rejects locally without transport when a policy write fails', async () => {
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-policy-failure', policyWrite.promise);
		const run = vi.fn();
		const service = new AcceptedInputSubmissionService(transport({ run }));
		const submission = service.run({
			chatId: 'chat-policy-failure',
			transcriptViewId: 'view-1',
			command: 'keep this draft',
		}).submit();
		policyWrite.reject(new Error('Policy save failed'));
		await expect(submission).rejects.toThrow();
		expect(run).not.toHaveBeenCalled();
	});

	it('composes settings and Script barriers without adding an idle wait', async () => {
		expect(pendingScriptPolicyAndSettings('chat-idle', null)).toBeNull();
		const settings = Promise.resolve(true);
		expect(pendingScriptPolicyAndSettings('chat-idle', settings)).toBe(settings);
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-combined', policyWrite.promise);
		const combined = pendingScriptPolicyAndSettings('chat-combined', settings);
		expect(combined).not.toBe(settings);
		policyWrite.resolve();
		await expect(combined).resolves.toBe(true);
	});
});
