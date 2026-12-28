import { describe, expect, it } from 'vitest';
import { doesCatalogBlockSubmission, resolveSubmissionReadiness, type SubmissionReadinessInput } from '../submission-readiness.js';

const chat = {
	status: 'running',
	agentId: 'claude',
	executorId: 'local',
	projectPath: '/workspace/project',
} as const;
const selection = {
	agentId: 'claude',
	executorId: 'local',
	projectPath: '/workspace/project',
	model: 'opus',
	apiProviderId: null,
	modelEndpointId: null,
};

const base = {
	chat,
	selection,
	text: 'hello',
	attachmentCount: 0,
	transformPending: false,
	unsupportedAttachments: false,
	directAdmissionPending: false,
	commandTarget: null,
	restoringQueuedSettings: false,
	inheritsQueuedOwner: false,
	hasPendingHandoff: false,
	agentAvailable: true,
	executionPolicy: 'conversation',
	executorReady: true,
	executorHasSnapshot: true,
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
		['hydrated native catalog bypass', { catalogValidated: false }, null],
		['hydrated literal chat remains catalog gated', { catalogValidated: false, executionPolicy: 'literal' }, 'catalog-loading'],
		['unchanged existing chat without a displayed project path', { catalogValidated: false, selection: { ...selection, projectPath: undefined } }, null],
		['hydrated catalog bypass after instance replacement', { catalogValidated: false, providerAvailable: false }, null],
		['optimistic inventory cannot bypass', { catalogValidated: false, executorHasSnapshot: false }, 'catalog-loading'],
		['cold before unavailable agent', { catalogValidated: false, agentAvailable: false, providerAvailable: false }, 'catalog-loading'],
		['cold custom provider', { catalogValidated: false, selection: { ...selection, apiProviderId: 'provider', modelEndpointId: 'endpoint' } }, 'catalog-loading'],
		['cold incomplete custom provider', { catalogValidated: false, selection: { ...selection, modelEndpointId: 'endpoint' } }, 'catalog-loading'],
		['cold agent switch', { catalogValidated: false, selection: { ...selection, agentId: 'codex' } }, 'catalog-loading'],
		['cold executor switch', { catalogValidated: false, selection: { ...selection, executorId: 'remote' } }, 'catalog-loading'],
		['cold folder switch', { catalogValidated: false, selection: { ...selection, projectPath: '/workspace/other' } }, 'catalog-loading'],
		['cold pending handoff back to durable owner', { catalogValidated: false, hasPendingHandoff: true }, 'catalog-loading'],
		['pending handoff also gates queue inheritance', { catalogValidated: false, hasPendingHandoff: true, inheritsQueuedOwner: true }, 'catalog-loading'],
		['cold executor command', { commandTarget: 'executor', catalogValidated: false, inheritsQueuedOwner: true }, 'catalog-loading'],
		['hydrated before pending transform', { catalogValidated: false, transformPending: true }, composer ? 'transform-pending' : null],
		['hydrated before unsupported attachment', { catalogValidated: false, unsupportedAttachments: true }, composer ? 'unsupported-attachments' : null],
		['cold draft', { chat: { ...chat, status: 'draft' }, catalogValidated: false, inheritsQueuedOwner: true }, 'catalog-loading'],
		['cold inherited queue', { catalogValidated: false, inheritsQueuedOwner: true }, null],
		['cold inherited custom provider queue', { catalogValidated: false, inheritsQueuedOwner: true, selection: { ...selection, apiProviderId: 'provider', modelEndpointId: 'endpoint' } }, null],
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
			chat: { ...chat, status: 'draft' }, executorReady: false, inheritsQueuedOwner: true,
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

describe('doesCatalogBlockSubmission', () => {
	it.each([
		['validated catalog', {}, false],
		['hydrated native ordinary input', { catalogValidated: false }, false],
		['cold empty ordinary input', { catalogValidated: false, agentAvailable: false, executionPolicy: null }, true],
		['cold empty unavailable command', { catalogValidated: false, agentAvailable: false, executionPolicy: null, commandTarget: 'unavailable' }, true],
		['cold empty controller command', { catalogValidated: false, agentAvailable: false, executionPolicy: null, commandTarget: 'controller' }, false],
		['missing inventory snapshot', { catalogValidated: false, executorHasSnapshot: false }, true],
		['pending handoff', { catalogValidated: false, hasPendingHandoff: true }, true],
		['inherited queued owner with a cold failed catalog', { catalogValidated: false, inheritsQueuedOwner: true, agentAvailable: false, executionPolicy: null }, false],
		['literal chat', { catalogValidated: false, executionPolicy: 'literal' }, true],
	] as const)('%s', (_, overrides, expected) => {
		expect(doesCatalogBlockSubmission({ ...base, ...overrides })).toBe(expected);
	});
});
