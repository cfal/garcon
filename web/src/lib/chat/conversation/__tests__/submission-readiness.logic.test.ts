import { describe, expect, it } from 'vitest';
import { resolveSubmissionReadiness, type SubmissionReadinessInput } from '../submission-readiness.js';

const base = {
	chat: { status: 'running' },
	text: 'hello',
	attachmentCount: 0,
	transformPending: false,
	unsupportedAttachments: false,
	directAdmissionPending: false,
	commandTarget: null,
	restoringQueuedSettings: false,
	inheritsQueuedOwner: false,
	agentAvailable: true,
	executorReady: true,
	catalogValidated: true,
	providerAvailable: true,
} satisfies Omit<SubmissionReadinessInput, 'caller'>;

describe.each(['composer', 'automatic-start'] as const)('%s readiness', caller => {
	const composer = caller === 'composer';
	it.each([
		['ordinary', {}, null],
		['missing selection', { chat: null }, 'missing-chat'],
		['pending admission', { directAdmissionPending: true }, 'admission-pending'],
		['pending transform', { transformPending: true }, composer ? 'transform-pending' : null],
		['unsupported file', { unsupportedAttachments: true }, composer ? 'unsupported-attachments' : null],
		['unknown policy', { commandTarget: 'unavailable' }, 'command-unavailable'],
		['restoring queue', { restoringQueuedSettings: true }, 'restoring-settings'],
		['offline before cold catalog', { executorReady: false, catalogValidated: false, agentAvailable: false }, 'executor-unavailable'],
		['cold before unavailable agent', { catalogValidated: false, agentAvailable: false, providerAvailable: false }, 'catalog-loading'],
		['cold executor command', { commandTarget: 'executor', catalogValidated: false, inheritsQueuedOwner: true }, 'catalog-loading'],
		['cold before pending transform', { catalogValidated: false, transformPending: true }, 'catalog-loading'],
		['cold before unsupported attachment', { catalogValidated: false, unsupportedAttachments: true }, 'catalog-loading'],
		['cold draft', { chat: { status: 'draft' }, catalogValidated: false, inheritsQueuedOwner: true }, 'catalog-loading'],
		['cold inherited queue', { catalogValidated: false, inheritsQueuedOwner: true }, null],
		['cold controller command', { commandTarget: 'controller', catalogValidated: false }, null],
		['missing agent', { agentAvailable: false }, 'agent-unavailable'],
		['offline or revoked', { executorReady: false }, 'executor-unavailable'],
		['missing endpoint', { providerAvailable: false }, 'provider-unavailable'],
		['whitespace', { text: '  \t\n' }, 'empty'],
		['empty', { text: '' }, 'empty'],
		['attachment alone', { text: '', attachmentCount: 1 }, null],
		['attachment and text', { attachmentCount: 1 }, null],
		['controller command', {
			commandTarget: 'controller', agentAvailable: false, executorReady: false,
			providerAvailable: false, restoringQueuedSettings: true,
		}, null],
		['draft cannot inherit', {
			chat: { status: 'draft' }, executorReady: false, inheritsQueuedOwner: true,
		}, 'executor-unavailable'],
		['inherited queue', { executorReady: false, inheritsQueuedOwner: true }, null],
		['executor command', {
			commandTarget: 'executor', executorReady: false, inheritsQueuedOwner: true,
		}, 'executor-unavailable'],
	] as const)('%s', (_, overrides, reason) => {
		expect(resolveSubmissionReadiness({ ...base, caller, ...overrides })).toEqual(
			reason ? { kind: 'blocked', reason } : { kind: 'ready' },
		);
	});
});
