import { describe, expect, it } from 'vitest';
import { planAfterCommand, planSteerPreference, planSubmission } from '../submission-plan.js';
import type { ChatStartupConfig } from '../../sessions/chat-session-types.js';

const startup = {
	agentId: 'claude', model: 'opus', permissionMode: 'default', thinkingMode: 'none',
	firstMessage: 'start', agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
} satisfies ChatStartupConfig;

describe('planSubmission', () => {
	const base = {
		caller: 'composer', text: ' hello ', attachmentCount: 0,
		isDraft: false, startup: undefined, readiness: { kind: 'ready' },
		literalOwner: false, literalInput: false,
	} satisfies Parameters<typeof planSubmission>[0];
	const automatic = { caller: 'automatic-start', isDraft: true, startup } as const;
	const clear = { text: '/clear', literalOwner: true };
	const offline = { kind: 'blocked', reason: 'executor-unavailable' } as const;
	const pending = { kind: 'blocked', reason: 'admission-pending' } as const;
	it.each([
		['ordinary text', {}, { kind: 'send', text: 'hello' }],
		['literal text', { literalOwner: true, literalInput: true }, { kind: 'send', text: ' hello ' }],
		['offline', { readiness: offline }, offline],
		['offline clear', { ...clear, readiness: offline }, { kind: 'clear' }],
		['pending clear', { ...clear, readiness: pending }, pending],
		['unsupported clear', { text: '/clear' }, { kind: 'blocked', reason: 'unsupported-clear' }],
		['draft clear', { ...clear, isDraft: true }, { kind: 'blocked', reason: 'draft-clear' }],
		['clear with file', { ...clear, attachmentCount: 1 }, { kind: 'blocked', reason: 'clear-attachments' }],
		['padded clear', { text: ' /clear' }, { kind: 'command', text: '/clear' }],
		['slash', { text: '/steer next' }, { kind: 'command', text: '/steer next' }],
		['automatic', automatic, { kind: 'draft', text: 'hello' }],
		['automatic command', { ...automatic, text: '/rename new' }, { kind: 'command', text: '/rename new' }],
		['literal start', { ...automatic, ...clear, literalInput: true }, { kind: 'draft', text: '/clear' }],
		['expired start', { ...automatic, startup: undefined }, { kind: 'blocked', reason: 'inactive-start' }],
		['offline start', { ...automatic, readiness: offline }, { kind: 'blocked', reason: 'unavailable-start' }],
		['pending start', { ...automatic, readiness: pending }, pending],
	] as const)('%s', (_, facts, expected) => {
		expect(planSubmission({ ...base, ...facts })).toEqual(expected);
	});
});

describe('planAfterCommand', () => {
	const handled = { kind: 'handled', outcome: 'accepted' } as const;
	const steer = { kind: 'steer', content: 'next' } as const;
	it.each([
		['handled', { resolution: handled }, handled],
		['steer', { resolution: steer, handoffChanged: true }, steer],
		['continue', {}, { kind: 'send', text: '/fork', activeTurn: false }],
		['literal', { literal: true }, { kind: 'send', text: ' /fork ', activeTurn: false }],
		['busy', { activeTurn: true }, { kind: 'send', text: '/fork', activeTurn: true }],
		['draft', { isDraft: true, startup }, { kind: 'draft', text: '/fork', startup, activeTurn: false }],
		['missing settings', { isDraft: true }, { kind: 'blocked', reason: 'missing-startup' }],
		['stale pick', { handoffChanged: true }, { kind: 'blocked', reason: 'handoff-changed' }],
	] as const)('%s', (_, facts, expected) => {
		expect(planAfterCommand({
			resolution: { kind: 'continue', content: ' /fork ' },
			literal: false, isDraft: false, startup: undefined, handoffChanged: false, activeTurn: false,
			...facts,
		})).toEqual(expected);
	});
});

describe('planSteerPreference', () => {
	it.each([
		['idle', false, false, null, 'send'],
		['pending switch', true, true, null, 'send'],
		['controller command', true, false, 'controller', 'send'],
		['active turn', true, false, null, 'steer'],
		['executor command', true, false, 'executor', 'steer'],
	] as const)('%s', (_, activeTurn, changesOwner, commandTarget, expected) => {
		expect(planSteerPreference({ activeTurn, changesOwner, commandTarget }).kind).toBe(expected);
	});
});
