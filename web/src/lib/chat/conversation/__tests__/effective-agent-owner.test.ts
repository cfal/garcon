import { describe, expect, it } from 'vitest';
import type { QueueEntry } from '$shared/queue-state';
import * as m from '$lib/paraglide/messages.js';
import {
	agentOwnerLabel,
	canSteerQueuedEntry,
	effectiveTailOwner,
	queuedOwnerSwitches,
} from '../effective-agent-owner.js';

const remote = '22222222-2222-4222-8222-222222222222';
const current = { agentId: 'claude', executorId: 'local', model: 'sonnet' };

function entry(id: string, owner?: QueueEntry['owner']): QueueEntry {
	return {
		id,
		content: 'Synthetic queued prompt',
		kind: 'turn',
		attachments: [],
		...(owner ? { owner } : {}),
		revision: 1,
		createdAt: '2026-08-04T00:00:00.000Z',
		updatedAt: '2026-08-04T00:00:00.000Z',
	};
}

const claude = { agentId: 'claude', executorId: 'local', model: 'sonnet' };
const codex = { agentId: 'codex', executorId: 'local', model: 'gpt-5.5' };
const amp = { agentId: 'amp', executorId: remote, model: 'smart' };

const sources = {
	catalogs: { forExecutor: () => ({ getAgentLabel: (agentId: string) => `Agent ${agentId}` }) },
	executors: { label: (executorId: string) => `Executor ${executorId}` },
};

describe('effective agent owner', () => {
	it('follows the last pinned entry, else the durable owner', () => {
		const queue = (entries: QueueEntry[]) => ({
			queue: { entries, steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 },
		});
		expect(effectiveTailOwner(current, null)).toBe(current);
		expect(effectiveTailOwner(current, queue([entry('a')]))).toBe(current);
		expect(effectiveTailOwner(current, queue([entry('a', codex), entry('b', amp), entry('c')]))).toBe(
			amp,
		);
	});

	it('marks only entries whose owner differs from the pinned entry before them', () => {
		const switches = queuedOwnerSwitches(
			[entry('a', claude), entry('b', codex), entry('steer'), entry('c', codex), entry('d', claude)],
			current,
		);
		expect([...switches]).toEqual([
			['b', codex],
			['d', claude],
		]);
	});

	it('lets only entries pinned to the current owner steer', () => {
		expect(canSteerQueuedEntry(entry('a'), current)).toBe(true);
		expect(canSteerQueuedEntry(entry('b', claude), current)).toBe(true);
		expect(canSteerQueuedEntry(entry('c', codex), current)).toBe(false);
		const pinned = entry('d', { ...claude, permissionMode: 'default', modelProtocol: 'openai-compatible' });
		const live = { ...current, permissionMode: 'default', modelProtocol: 'openai-compatible' } as const;
		expect(canSteerQueuedEntry(pinned, live)).toBe(true);
		expect(canSteerQueuedEntry(pinned, { ...live, permissionMode: 'manualBypass' })).toBe(false);
		expect(canSteerQueuedEntry(pinned, { ...live, modelProtocol: null })).toBe(false);
		expect(canSteerQueuedEntry(pinned, { ...live, model: 'different' })).toBe(false);
	});

	it('names the executor only when it differs from the chat', () => {
		expect(agentOwnerLabel(codex, null, sources)).toBe('Agent codex');
		expect(agentOwnerLabel(amp, current, sources)).toBe(
			m.chat_agent_owner_on_executor({ agent: 'Agent amp', executor: `Executor ${remote}` }),
		);
	});

	it('preserves a folder-only handoff after removing the previous switch', () => {
		const live = { ...current, projectPath: '/workspace/source' };
		const destination = { ...claude, projectPath: '/workspace/destination' };
		const returned = entry('return', destination);
		expect([...queuedOwnerSwitches([returned], live)]).toEqual([['return', destination]]);
		expect(canSteerQueuedEntry(returned, live)).toBe(false);
		expect(agentOwnerLabel(destination, live, sources)).toBe('Agent claude in /workspace/destination');
	});
});
